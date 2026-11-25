//! loom's look in GPUI: its theme, its fonts and its widgets. Knows nothing of
//! loomd: the app feeds it data.

pub mod bidi;
pub mod button;
pub mod focus;
pub mod fonts;
pub mod lines;
pub mod scroll;
pub mod text_input;
pub mod theme;

/// Binds every widget's keys (once, at start).
pub fn bind_keys(cx: &mut gpui::App) {
    button::bind_keys(cx);
    focus::bind_keys(cx);
    text_input::bind_keys(cx);
}
