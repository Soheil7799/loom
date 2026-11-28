//! loom's look in GPUI: its theme, its fonts and its widgets. Knows nothing of
//! loomd: the app feeds it data.

pub mod a11y_text;
pub mod bidi;
pub mod button;
pub mod chip;
pub mod choice;
pub mod code_editor;
pub mod dialog;
pub mod focus;
pub mod fonts;
pub mod kbd;
pub mod lines;
pub mod menu;
pub mod motion;
pub mod popover;
pub mod scroll;
pub mod scrollbar;
pub mod split;
pub mod toast;
pub mod tooltip;
pub mod text_input;
pub mod theme;

/// Binds every widget's keys (once, at start).
pub fn bind_keys(cx: &mut gpui::App) {
    button::bind_keys(cx);
    choice::bind_keys(cx);
    code_editor::bind_keys(cx);
    dialog::bind_keys(cx);
    menu::bind_keys(cx);
    focus::bind_keys(cx);
    text_input::bind_keys(cx);
}
