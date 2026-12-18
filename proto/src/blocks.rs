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
    /// The first row is the header; `rtl` its direction (`table_rtl`).
    Table { rows: Vec<Vec<Vec<Span>>>, rtl: bool },
    Rule,
}

/// `fg`: the colour of code the highlighter leaves plain.
pub fn from_segments(segments: &[Segment], fg: [u8; 3]) -> Vec<Block> {
    from_segments_with(segments, |lang, code| highlight(lang, code, fg))
}

/// As `from_segments`, each code block's colours from `colour(lang, code)` (a streaming
/// reply's: highlighted again only where it grew, see `highlight_resume`).
pub fn from_segments_with(segments: &[Segment], mut colour: impl FnMut(&str, &str) -> Vec<Vec<Run>>) -> Vec<Block> {
    segments
        .iter()
        .map(|s| match s {
            Segment::Text(markup) => Block::Text(lines(markup)),
            Segment::Code { lang, code } => Block::Code { lang: lang.clone(), code: code.clone(), lines: colour(lang, code) },
            Segment::Table(rows) => {
                let rows: Vec<Vec<Vec<Span>>> = rows.iter().map(|r| r.iter().map(|c| spans(c)).collect()).collect();
                Block::Table { rtl: table_rtl(&rows), rows }
            }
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

/// A table's direction: its first strong character, in whichever cell it is (a first column of
/// numbers or "#" says nothing).
pub fn table_rtl(rows: &[Vec<Vec<Span>>]) -> bool {
    rows.iter()
        .flatten()
        .flatten()
        .find(|s| s.text.chars().any(char::is_alphabetic))
        .is_some_and(|s| first_strong_rtl(&s.text))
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

/// syntect's syntaxes and loom's code theme, loaded once: "base16-eighties.dark" on a dark
/// theme, "InspiredGitHub" on a light one.
fn syntect(dark: bool) -> (&'static syntect::parsing::SyntaxSet, &'static syntect::highlighting::Theme) {
    use std::sync::OnceLock;
    use syntect::highlighting::ThemeSet;
    use syntect::parsing::SyntaxSet;
    static SYNTAX: OnceLock<SyntaxSet> = OnceLock::new();
    static THEMES: OnceLock<ThemeSet> = OnceLock::new();
    let name = if dark { "base16-eighties.dark" } else { "InspiredGitHub" };
    (SYNTAX.get_or_init(SyntaxSet::load_defaults_newlines), &THEMES.get_or_init(ThemeSet::load_defaults).themes[name])
}

/// Whether text in `fg` is on a dark theme (light text): it picks the code theme, so every
/// cache keyed by `fg` is coloured again when the theme changes.
fn dark(fg: [u8; 3]) -> bool {
    crate::palette::contrast(fg, [0, 0, 0]) > crate::palette::contrast(fg, [255, 255, 255])
}

/// The darkest background code sits on in a light theme (a code box is the sidebar's colour,
/// a diff row tinted red or green), and the lightest in a dark one.
const LIGHT_CODE_BG: [u8; 3] = [0xdc, 0xdc, 0xdc];
const DARK_CODE_BG: [u8; 3] = [0x26, 0x30, 0x40];

/// `c` taken toward black (light theme) or white (dark) until it reads at 4.5:1 on code's
/// background (syntect's comment greys and light yellows don't).
fn readable(c: [u8; 3], dark: bool) -> [u8; 3] {
    let (bg, to) = if dark { (DARK_CODE_BG, 255.0) } else { (LIGHT_CODE_BG, 0.0) };
    (0..=20)
        .map(|step| c.map(|v| (f32::from(v) + (to - f32::from(v)) * step as f32 / 20.0).round() as u8))
        .find(|m| crate::palette::contrast(*m, bg) >= 4.5)
        .unwrap_or(if dark { [255; 3] } else { [0; 3] })
}

fn plain(line: &str, fg: [u8; 3]) -> Vec<Run> {
    vec![Run { text: line.to_owned(), rgb: fg, bold: false, italic: false }]
}

/// One line's runs (with its line break, if it has one).
fn line_runs(h: &mut syntect::easy::HighlightLines<'_>, line: &str, fg: [u8; 3]) -> Vec<Run> {
    use syntect::highlighting::FontStyle;
    let dark = dark(fg);
    match h.highlight_line(line, syntect(dark).0) {
        Ok(runs) => runs
            .into_iter()
            .map(|(st, t)| Run {
                text: t.trim_end_matches('\n').to_owned(),
                rgb: readable([st.foreground.r, st.foreground.g, st.foreground.b], dark),
                bold: st.font_style.contains(FontStyle::BOLD),
                italic: st.font_style.contains(FontStyle::ITALIC),
            })
            .filter(|r| !r.text.is_empty())
            .collect(),
        Err(_) => plain(line.trim_end_matches('\n'), fg),
    }
}

/// Code colours (syntect: its "base16-eighties.dark" theme when `fg`, the theme's text
/// colour, is light; "InspiredGitHub" when it is dark). `fg` colours what isn't highlighted.
pub fn highlight(lang: &str, code: &str, fg: [u8; 3]) -> Vec<Vec<Run>> {
    let (syntax_set, theme) = syntect(dark(fg));
    let syntax = (!lang.is_empty()).then(|| syntax_set.find_syntax_by_token(lang)).flatten();
    let Some(syntax) = syntax else { return code.lines().map(|l| plain(l, fg)).collect() };
    let mut h = syntect::easy::HighlightLines::new(syntax, theme);
    syntect::util::LinesWithEndings::from(code).map(|l| line_runs(&mut h, l, fg)).collect()
}

/// A code block highlighted to its last whole line, with syntect's state there.
pub struct Resume {
    lang: String,
    fg: [u8; 3],
    /// The code's whole lines highlighted, ending in a line break (or empty).
    done: String,
    lines: Vec<Vec<Run>>,
    state: (syntect::highlighting::HighlightState, syntect::parsing::ParseState),
}

impl Resume {
    /// Whether `code` goes on from what was highlighted (its lines kept are still right).
    pub fn fits(&self, lang: &str, code: &str, fg: [u8; 3]) -> bool {
        self.lang == lang && self.fg == fg && code.starts_with(&self.done)
    }
}

/// As `highlight`, for a code block streaming in: highlighted again every frame, and syntect
/// costs about 0.4 ms a line (a 14-line block took 7 ms a frame). `resume` keeps the block's
/// whole lines and syntect's state after them, so only lines new since the last call are
/// highlighted; code that doesn't go on from it starts afresh.
pub fn highlight_resume(resume: &mut Option<Resume>, lang: &str, code: &str, fg: [u8; 3]) -> Vec<Vec<Run>> {
    use syntect::easy::HighlightLines;
    let (syntax_set, theme) = syntect(dark(fg));
    let syntax = (!lang.is_empty()).then(|| syntax_set.find_syntax_by_token(lang)).flatten();
    let Some(syntax) = syntax else { return code.lines().map(|l| plain(l, fg)).collect() };
    let r = match resume.take().filter(|r| r.fits(lang, code, fg)) {
        Some(r) => resume.insert(r),
        None => resume.insert(Resume { lang: lang.to_owned(), fg, done: String::new(), lines: Vec::new(), state: HighlightLines::new(syntax, theme).state() }),
    };
    let rest = &code[r.done.len()..];
    let whole = rest.rfind('\n').map_or(0, |i| i + 1);
    if whole > 0 {
        let (hs, ps) = r.state.clone();
        let mut h = HighlightLines::from_state(theme, hs, ps);
        r.lines.extend(syntect::util::LinesWithEndings::from(&rest[..whole]).map(|l| line_runs(&mut h, l, fg)));
        r.done.push_str(&rest[..whole]);
        r.state = h.state();
    }
    let mut out = r.lines.clone();
    if whole < rest.len() {
        // The line still coming: from a copy of the state, kept out of `resume`.
        let (hs, ps) = r.state.clone();
        out.push(line_runs(&mut HighlightLines::from_state(theme, hs, ps), &rest[whole..], fg));
    }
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
    fn a_table_takes_its_direction_from_its_first_letter() {
        let row = |cells: &[&str]| cells.iter().map(|t| vec![Span { text: (*t).into(), style: Style::default() }]).collect::<Vec<_>>();
        assert!(table_rtl(&[row(&["#", "نام"])]), "a # column first");
        assert!(table_rtl(&[row(&["#", "۱"]), row(&["1", "نام"])]), "the first letter in row 2");
        assert!(!table_rtl(&[row(&["1", "name", "نام"])]));
        assert!(!table_rtl(&[row(&["", "۲"])]), "no letter at all");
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
    fn code_reads_on_its_background_in_either_theme() {
        let code = "// a comment\n#[derive(Debug)]\nfn main() { let s = \"x\"; let n = 0x1f; println!(\"{s}\"); }\n";
        for (lang, fg, bg) in [("rs", [0x1c, 0x21, 0x29], LIGHT_CODE_BG), ("rs", [0xec, 0xe8, 0xe1], DARK_CODE_BG), ("py", [0, 0, 0], LIGHT_CODE_BG), ("rs", [255; 3], DARK_CODE_BG)] {
            let runs: Vec<Run> = highlight(lang, code, fg).into_iter().flatten().collect();
            assert!(runs.iter().map(|r| r.rgb).collect::<std::collections::HashSet<_>>().len() > 1, "{lang}: still coloured");
            for r in runs {
                assert!(crate::palette::contrast(r.rgb, bg) >= 4.5, "{lang} {:?}: {:?}", r.text, r.rgb);
            }
        }
    }

    #[test]
    fn code_streaming_in_is_coloured_as_when_whole() {
        let code = "/* a comment\n   over lines */\nfn main() {\n    let s = \"x\";\n}\n";
        let fg = [1, 2, 3];
        let mut r = None;
        // A character at a time, as a streamed block grows.
        for end in (0..=code.len()).filter(|&e| code.is_char_boundary(e)) {
            assert_eq!(highlight_resume(&mut r, "rs", &code[..end], fg), highlight("rs", &code[..end], fg), "at {end}");
        }
        // Several lines at once, an edit in the middle, another language: each as whole.
        let edited = code.replace("over lines", "under lines");
        for (lang, c) in [("rs", &code[..12]), ("rs", code), ("rs", edited.as_str()), ("py", "x = 1\ny"), ("", "plain\n")] {
            assert_eq!(highlight_resume(&mut r, lang, c, fg), highlight(lang, c, fg), "{lang}: {c}");
        }
        // Two blocks of one language in turn, and two streams at once, each with its own.
        let other = "let t = 'c';\nstruct S;\n";
        let (mut a, mut b) = (None, None);
        for end in 1..=other.len() {
            let (ca, cb) = (&code[..end.min(code.len())], &other[..end]);
            assert_eq!(highlight_resume(&mut r, "rs", ca, fg), highlight("rs", ca, fg));
            assert_eq!(highlight_resume(&mut r, "rs", cb, fg), highlight("rs", cb, fg));
            assert_eq!(highlight_resume(&mut a, "rs", ca, fg), highlight("rs", ca, fg));
            assert_eq!(highlight_resume(&mut b, "rs", cb, fg), highlight("rs", cb, fg));
        }
    }
}
