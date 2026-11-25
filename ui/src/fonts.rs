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
