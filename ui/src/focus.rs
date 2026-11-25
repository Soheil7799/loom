//! Moving keyboard focus: Tab and Shift+Tab, through every element with a tab stop. Bound in
//! the `Window` key context (each window's root names it): a binding with no context would
//! match at the focused element itself and beat every more specific one (a chat's Tab).

use gpui::{App, KeyBinding, Window, actions};

actions!(focus, [Next, Previous]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("tab", Next, Some("Window")), KeyBinding::new("shift-tab", Previous, Some("Window"))]);
}

/// For a window's root element: `.on_action(focus::next).on_action(focus::previous)`.
pub fn next(_: &Next, window: &mut Window, cx: &mut App) {
    window.focus_next(cx);
}

pub fn previous(_: &Previous, window: &mut Window, cx: &mut App) {
    window.focus_prev(cx);
}
