//! loom's segments (markup from markdown.rs) as plain blocks the window draws:
//! lines of styled spans, code with its colours, tables of styled cells, rules.
//!
//! How the window draws each:
//! - Text: Onest, line height 1.4. Headings bold at 1.35 / 1.18 / 1.05 times, with 10 / 8 / 6 px
//!   above. Inline code: JetBrains Mono at 0.92, behind it the text colour at 20 % grey
//!   (the theme's inline-code background). Links underlined. A blank line between paragraphs.
//! - List items: the marker ("•" or "3.") hangs; wrapped lines start under the text, not the
//!   marker. Depth n is indented by 4 spaces' width per level.
//! - Quotes: set in 16 px, a 3 px bar at the left (text colour at 35 %).
//! - Code: JetBrains Mono 0.92, a box of the text colour at 7 % (radius 8, padding 8 x 12),
//!   above it a header line with the language at the left and "Copy" at the right; 14 px below.
//! - Tables: a box at 3 % with a 1 px border at 14 %, the header row at 6 %, quiet and bold
//!   at 0.9; 1 px lines at 10 % between rows; cells padded 5 px above and below, 12 px at the
//!   sides, columns 28 px apart, a long cell wraps inside its column.
//! - Rule: a 1 px line at 20 %.

use crate::markdown::Segment;

/// What an HTML element does to the style of the text inside it.
type Styler = Box<dyn Fn(&mut Style)>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    /// Inline code (`tt` or the code span): JetBrains Mono.
    pub mono: bool,
    /// The inline code span: mono, 0.92, a grey background.
    pub code: bool,
    pub link: Option<String>,
    /// A heading's level, 1-3.
    pub heading: Option<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LineKind {
    Plain,
    /// The gap between paragraphs.
    Blank,
    Heading(u8),
    Quote,
    /// A list item: its marker ("•", "3.", "☑") apart from the text, to hang it.
    Item { marker: String, depth: usize },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub kind: LineKind,
    pub spans: Vec<Span>,
    /// The first strong character is right-to-left (Persian, Arabic, Hebrew): Pango sets
    /// such a paragraph right-aligned and right-to-left.
    pub rtl: bool,
}

/// A run of code text in one colour.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub text: String,
    pub rgb: [u8; 3],
    pub bold: bool,
    pub italic: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Text(Vec<Line>),
    /// `lines`: the code a line at a time, each as coloured runs.
    Code { lang: String, code: String, lines: Vec<Vec<Run>> },
    /// The first row is the header.
    Table { rows: Vec<Vec<Vec<Span>>> },
    Rule,
}

/// `fg`: the colour of code the highlighter leaves plain.
pub fn from_segments(segments: &[Segment], fg: [u8; 3]) -> Vec<Block> {
    segments
        .iter()
        .map(|s| match s {
            Segment::Text(markup) => Block::Text(lines(markup)),
            Segment::Code { lang, code } => Block::Code { lang: lang.clone(), code: code.clone(), lines: highlight(lang, code, fg) },
            Segment::Table(rows) => Block::Table { rows: rows.iter().map(|r| r.iter().map(|c| spans(c)).collect()).collect() },
            Segment::Rule => Block::Rule,
        })
        .collect()
}

/// The markup's lines, as rich.rs's insert_markup + indent_lines see them.
pub fn lines(markup: &str) -> Vec<Line> {
    let mut markup = markup.to_owned();
    while markup.contains("\n\n\n") {
        markup = markup.replace("\n\n\n", "\n\n");
    }
    // A style can stay open across a line break (bold over a soft break kept by
    // typed_segments), so spans are made from the whole markup, then cut at each '\n'.
    let all = spans(markup.trim_matches('\n'));
    let mut out: Vec<Line> = Vec::new();
    let mut current: Vec<Span> = Vec::new();
    for span in all {
        let mut parts = span.text.split('\n').peekable();
        while let Some(part) = parts.next() {
            if !part.is_empty() {
                current.push(Span { text: part.to_owned(), style: span.style.clone() });
            }
            if parts.peek().is_some() {
                out.push(line(std::mem::take(&mut current)));
            }
        }
    }
    out.push(line(current));
    out
}

fn line(spans: Vec<Span>) -> Line {
    let text: String = spans.iter().map(|s| s.text.as_str()).collect();
    let rtl = first_strong_rtl(&text);
    if text.trim().is_empty() {
        return Line { kind: LineKind::Blank, spans: Vec::new(), rtl };
    }
    if let Some(level) = spans.first().and_then(|s| s.style.heading) {
        return Line { kind: LineKind::Heading(level), spans, rtl };
    }
    if text.starts_with("▎ ") {
        return Line { kind: LineKind::Quote, spans: cut_front(spans, "▎ ".len()), rtl };
    }
    let spaces = text.len() - text.trim_start_matches(' ').len();
    let body = &text[spaces..];
    let digits = body.chars().take_while(char::is_ascii_digit).count();
    let (marker, len) = if body.starts_with("•  ") {
        ("•".to_owned(), "•  ".len())
    } else if digits > 0 && body[digits..].starts_with(". ") {
        (body[..digits + 1].to_owned(), digits + 2)
    } else {
        return Line { kind: LineKind::Plain, spans, rtl };
    };
    Line { kind: LineKind::Item { marker, depth: spaces / 4 }, spans: cut_front(spans, spaces + len), rtl }
}

/// The spans without their first `bytes` bytes of text.
fn cut_front(spans: Vec<Span>, mut bytes: usize) -> Vec<Span> {
    let mut out = Vec::new();
    for mut s in spans {
        if bytes >= s.text.len() {
            bytes -= s.text.len();
            continue;
        }
        s.text = s.text[bytes..].to_owned();
        bytes = 0;
        out.push(s);
    }
    out
}

/// Markup (the elements markdown.rs writes) as styled spans, as rich.rs's tag_for reads it.
pub fn spans(markup: &str) -> Vec<Span> {
    let mut out = Vec::new();
    let mut open: Vec<Option<Styler>> = Vec::new();
    let mut rest = markup;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('<') {
            let Some(close) = after.find('>') else { break };
            let inside = &after[..close];
            rest = &after[close + 1..];
            if inside.starts_with('/') {
                open.pop();
            } else {
                open.push(element(inside));
            }
            continue;
        }
        let stop = rest.find('<').unwrap_or(rest.len());
        let text = unescape(&rest[..stop]);
        rest = &rest[stop..];
        let mut style = Style::default();
        for apply in open.iter().flatten() {
            apply(&mut style);
        }
        match out.last_mut() {
            Some(Span { text: last, style: s }) if *s == style => last.push_str(&text),
            _ => out.push(Span { text, style }),
        }
    }
    out
}

fn element(inside: &str) -> Option<Styler> {
    let (name, attrs) = inside.split_once(' ').unwrap_or((inside, ""));
    let attr = |key: &str| attrs.split(&format!("{key}=\"")).nth(1).and_then(|v| v.split('"').next()).map(unescape);
    Some(match name {
        "b" => Box::new(|s: &mut Style| s.bold = true),
        "i" => Box::new(|s: &mut Style| s.italic = true),
        "s" => Box::new(|s: &mut Style| s.strike = true),
        "tt" => Box::new(|s: &mut Style| s.mono = true),
        "a" => {
            let href = attr("href").unwrap_or_default();
            Box::new(move |s: &mut Style| s.link = Some(href.clone()))
        }
        "span" if attr("size").is_some() => {
            let level = match attr("size").as_deref() {
                Some("x-large") => 1,
                Some("large") => 2,
                _ => 3,
            };
            Box::new(move |s: &mut Style| {
                s.heading = Some(level);
                s.bold = true;
            })
        }
        "span" if attr("font_family").is_some() => Box::new(|s: &mut Style| {
            s.mono = true;
            s.code = true;
        }),
        _ => return None,
    })
}

/// rich.rs's unescape: entities back to text.
pub fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find(';') else { break };
        let entity = &rest[1..end];
        let ch = match entity {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix('#')
                .and_then(|n| match n.strip_prefix('x') {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => n.parse().ok(),
                })
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Pango's rule for a paragraph's direction: its first strong character.
pub fn first_strong_rtl(text: &str) -> bool {
    for c in text.chars() {
        let u = c as u32;
        // Letters only: Persian/Arabic digits (۱۲۳) and punctuation (، ؟) are weak or neutral.
        if c.is_alphabetic() && matches!(u, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF) {
            return true;
        }
        if c.is_alphabetic() {
            return false;
        }
    }
    false
}

/// Code colours (syntect, its "base16-eighties.dark" theme). `fg` colours what isn't
/// highlighted.
///
/// The last code highlighted is kept to its last whole line, with syntect's state there: a code
/// block streaming in is highlighted again every frame, and syntect costs about 0.4 ms a line,
/// so only the lines new since then are (a 14-line block took 7 ms a frame).
pub fn highlight(lang: &str, code: &str, fg: [u8; 3]) -> Vec<Vec<Run>> {
    use std::cell::RefCell;
    use std::sync::OnceLock;
    use syntect::easy::HighlightLines;
    use syntect::highlighting::{FontStyle, HighlightState, ThemeSet};
    use syntect::parsing::{ParseState, SyntaxSet};
    struct Resume {
        lang: String,
        fg: [u8; 3],
        /// The code's whole lines highlighted, ending in a line break (or empty).
        done: String,
        lines: Vec<Vec<Run>>,
        state: (HighlightState, ParseState),
    }
    thread_local! {
        static LAST: RefCell<Option<Resume>> = const { RefCell::new(None) };
    }
    static SYNTAX: OnceLock<SyntaxSet> = OnceLock::new();
    static THEMES: OnceLock<ThemeSet> = OnceLock::new();
    let syntax_set = SYNTAX.get_or_init(SyntaxSet::load_defaults_newlines);
    let theme = &THEMES.get_or_init(ThemeSet::load_defaults).themes["base16-eighties.dark"];
    let plain = |l: &str| vec![Run { text: l.to_owned(), rgb: fg, bold: false, italic: false }];
    let syntax = (!lang.is_empty()).then(|| syntax_set.find_syntax_by_token(lang)).flatten();
    let Some(syntax) = syntax else { return code.lines().map(plain).collect() };
    let run_line = |h: &mut HighlightLines<'_>, l: &str| match h.highlight_line(l, syntax_set) {
        Ok(runs) => runs
            .into_iter()
            .map(|(st, t)| Run {
                text: t.trim_end_matches('\n').to_owned(),
                rgb: [st.foreground.r, st.foreground.g, st.foreground.b],
                bold: st.font_style.contains(FontStyle::BOLD),
                italic: st.font_style.contains(FontStyle::ITALIC),
            })
            .filter(|r| !r.text.is_empty())
            .collect(),
        Err(_) => plain(l.trim_end_matches('\n')),
    };
    let last = LAST.with(|l| l.borrow_mut().take()).filter(|r| r.lang == lang && r.fg == fg && code.starts_with(&r.done));
    let mut resume = last.unwrap_or_else(|| Resume {
        lang: lang.to_owned(),
        fg,
        done: String::new(),
        lines: Vec::new(),
        state: HighlightLines::new(syntax, theme).state(),
    });
    let rest = &code[resume.done.len()..];
    let whole = rest.rfind('\n').map_or(0, |i| i + 1);
    let mut h = HighlightLines::from_state(theme, resume.state.0, resume.state.1);
    for l in syntect::util::LinesWithEndings::from(&rest[..whole]) {
        let runs = run_line(&mut h, l);
        resume.lines.push(runs);
    }
    resume.done.push_str(&rest[..whole]);
    resume.state = h.state();
    let mut out = resume.lines.clone();
    if whole < rest.len() {
        // The line still coming: highlighted from a copy of the state, kept out of the cache.
        let mut h = HighlightLines::from_state(theme, resume.state.0.clone(), resume.state.1.clone());
        out.push(run_line(&mut h, &rest[whole..]));
    }
    LAST.with(|l| *l.borrow_mut() = Some(resume));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_lists_hang_and_numbers_keep_their_dot() {
        let l = lines("•  one\n    •  <b>two</b>\n3. three");
        assert_eq!(l[0].kind, LineKind::Item { marker: "•".into(), depth: 0 });
        assert_eq!(l[1].kind, LineKind::Item { marker: "•".into(), depth: 1 });
        assert_eq!(l[1].spans, vec![Span { text: "two".into(), style: Style { bold: true, ..Default::default() } }]);
        assert_eq!(l[2].kind, LineKind::Item { marker: "3.".into(), depth: 0 });
        assert_eq!(l[2].spans[0].text, "three");
    }

    #[test]
    fn persian_lines_are_right_to_left() {
        assert!(lines("سلام <b>دنیا</b> loom")[0].rtl);
        assert!(!lines("loom سلام")[0].rtl);
        // Digits and punctuation are not strong: the first letter decides.
        assert!(!lines("۱۲۳ apples")[0].rtl);
        assert!(lines("۱۲۳ سیب")[0].rtl);
        assert!(!lines("؟ why")[0].rtl);
    }

    #[test]
    fn code_is_coloured_a_line_at_a_time() {
        let l = highlight("rs", "fn main() {\n    let x = 1;\n}", [255, 255, 255]);
        assert_eq!(l.len(), 3);
        let text: String = l[1].iter().map(|r| r.text.as_str()).collect();
        assert_eq!(text, "    let x = 1;");
        assert!(l[0].iter().map(|r| r.rgb).collect::<std::collections::HashSet<_>>().len() > 1);
    }

    #[test]
    fn code_streaming_in_is_coloured_as_when_whole() {
        let code = "/* a comment\n   over lines */\nfn main() {\n    let s = \"x\";\n}\n";
        // A character at a time, as a streamed block grows (from what was kept), then another
        // language and a different code between, which start afresh.
        for end in (0..=code.len()).filter(|&e| code.is_char_boundary(e)) {
            assert_eq!(highlight("rs", &code[..end], [1, 2, 3]), fresh("rs", &code[..end]), "at {end}");
        }
        assert_eq!(highlight("py", "x = 1\n", [1, 2, 3]), fresh("py", "x = 1\n"));
        assert_eq!(highlight("rs", "let y = 2;", [1, 2, 3]), fresh("rs", "let y = 2;"));
    }

    /// The code highlighted with nothing kept from before.
    fn fresh(lang: &str, code: &str) -> Vec<Vec<Run>> {
        // (another language's call in between drops what was kept)
        highlight("js", "var a;\n", [1, 2, 3]);
        highlight(lang, code, [1, 2, 3])
    }
}
