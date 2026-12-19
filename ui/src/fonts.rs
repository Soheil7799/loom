//! loom's fonts, inside the binary (their licences: `data/fonts/OFL-*.txt`): Onest for text,
//! JetBrains Mono for code, Vazirmatn for Persian and Arabic.

use std::borrow::Cow;

use gpui::{App, Font, FontFallbacks, FontFeatures, FontStyle, FontWeight};

pub const SANS: &str = "Onest";
pub const MONO: &str = "JetBrains Mono";
pub const PERSIAN: &str = "Vazirmatn";

const FILES: &[&[u8]] = &[
    include_bytes!("../../data/fonts/onest.ttf"),
    include_bytes!("../../data/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../../data/fonts/JetBrainsMono-Bold.ttf"),
    include_bytes!("../../data/fonts/Vazirmatn-Regular.ttf"),
    include_bytes!("../../data/fonts/Vazirmatn-Bold.ttf"),
];

/// Makes loom's fonts available to the app's text (once, at start).
pub fn load(cx: &mut App) {
    let fonts = FILES.iter().map(|f| Cow::Borrowed(*f)).collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("loom: fonts not loaded: {err}");
    }
}

/// Text in `family`, falling back to Vazirmatn for scripts it lacks.
pub fn font(family: &'static str, weight: FontWeight) -> Font {
    Font {
        family: family.into(),
        features: FontFeatures::default(),
        fallbacks: Some(FontFallbacks::from_fonts(vec![PERSIAN.into()])),
        weight,
        style: FontStyle::Normal,
    }
}

/// Onest with figures of one width (`tnum`), for numbers that tick: they don't jiggle the
/// text beside them as they change.
pub fn digits(weight: FontWeight) -> Font {
    Font { features: FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])), ..font(SANS, weight) }
}

fn arabic_script(c: char) -> bool {
    matches!(c as u32, 0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF)
}

/// `text` cut into (byte length, Persian?) pieces, to set the Persian ones in Vazirmatn (named
/// per run: a fallback font loses bold). A piece changes at a letter of the other script;
/// spaces, digits and punctuation stay with the piece they're in.
pub fn by_script(text: &str) -> Vec<(usize, bool)> {
    let mut out = Vec::new();
    let (mut start, mut current) = (0, None::<bool>);
    for (i, c) in text.char_indices().filter(|(_, c)| c.is_alphabetic()) {
        let rtl = arabic_script(c);
        match current {
            Some(r) if r != rtl => {
                out.push((i - start, r));
                start = i;
                current = Some(rtl);
            }
            None => current = Some(rtl),
            _ => {}
        }
    }
    if start < text.len() {
        out.push((text.len() - start, current == Some(true)));
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn persian_pieces_are_split_out() {
        assert_eq!(super::by_script("loom در حالت dark"), [(5, false), ("در حالت ".len(), true), (4, false)]);
        assert_eq!(super::by_script("123"), [(3, false)]);
    }
}
