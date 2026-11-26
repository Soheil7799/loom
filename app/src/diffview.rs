//! A diff's rows as the chat and the files panel draw them: a hunk's head, then each line
//! with its numbers on the old and new side, its sign, and its coloured text on a tint.

use gpui::{AnyElement, FontWeight, Hsla, SharedString, TextRun, div, prelude::*, px, rgb};
use loom_proto::diff::Hunk;
use loom_ui::fonts::MONO;
use loom_ui::theme::Theme;

/// Hunk `hunk`'s row `line` (None: its head), text `size` pixels high.
pub fn row(hunk: &Hunk, line: Option<usize>, theme: &Theme, size: f32) -> AnyElement {
    let Some(ix) = line else {
        return div().font_family(MONO).text_size(px(size)).text_color(theme.accent).pt(px(4.)).truncate().child(hunk.head.clone()).into_any_element();
    };
    let Some(l) = hunk.lines.get(ix) else { return div().into_any_element() };
    let tint = match l.sign {
        '+' => theme.ok.opacity(0.10),
        '-' => theme.err.opacity(0.10),
        _ => gpui::transparent_black(),
    };
    let number = |n: Option<u32>| n.map_or(String::new(), |n| n.to_string());
    let text = if l.text.is_empty() { " ".to_owned() } else { l.text.clone() };
    let runs = hunk.runs.get(ix).filter(|r| !r.is_empty() && r.iter().map(|r| r.text.len()).sum::<usize>() == l.text.len());
    let body = match runs {
        Some(runs) => {
            let text_runs: Vec<TextRun> = runs
                .iter()
                .map(|r| TextRun {
                    len: r.text.len(),
                    font: gpui::Font { family: MONO.into(), weight: if r.bold { FontWeight::BOLD } else { FontWeight::NORMAL }, ..Default::default() },
                    color: rgb(u32::from(r.rgb[0]) << 16 | u32::from(r.rgb[1]) << 8 | u32::from(r.rgb[2])).into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                })
                .collect();
            gpui::StyledText::new(SharedString::from(l.text.clone())).with_runs(text_runs).into_any_element()
        }
        None => div().child(text).into_any_element(),
    };
    let sign_colour: Hsla = match l.sign {
        '+' => theme.ok,
        '-' => theme.err,
        _ => theme.quiet,
    };
    div()
        .w_full()
        .flex()
        .font_family(MONO)
        .text_size(px(size))
        .bg(tint)
        .whitespace_nowrap()
        .child(div().w(px(size * 2.6)).flex_shrink_0().text_color(theme.quiet).child(number(l.old)))
        .child(div().w(px(size * 2.6)).flex_shrink_0().text_color(theme.quiet).child(number(l.new)))
        .child(div().w(px(size)).flex_shrink_0().text_color(sign_colour).child(l.sign.to_string()))
        .child(div().flex_1().min_w_0().overflow_hidden().child(body))
        .into_any_element()
}

/// Every row of `hunks` in order: (hunk, None for its head or Some(line)).
pub fn rows(hunks: &[Hunk]) -> Vec<(usize, Option<usize>)> {
    hunks.iter().enumerate().flat_map(|(h, hunk)| std::iter::once((h, None)).chain((0..hunk.lines.len()).map(move |l| (h, Some(l))))).collect()
}

/// The language a path's extension names, for colouring ("rs" for "a/b.rs").
pub fn lang_of(path: &str) -> String {
    std::path::Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or_default().to_owned()
}
