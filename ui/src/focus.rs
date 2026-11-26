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

/// Tab inside a modal (settings): the next tab stop within `inside`, past those outside it
/// (the window's order goes round, so it comes back in).
pub fn next_within(inside: &gpui::FocusHandle, window: &mut Window, cx: &mut App) {
    step_within(inside, true, window, cx);
}

pub fn previous_within(inside: &gpui::FocusHandle, window: &mut Window, cx: &mut App) {
    step_within(inside, false, window, cx);
}

fn step_within(inside: &gpui::FocusHandle, forward: bool, window: &mut Window, cx: &mut App) {
    // Bounded: a window with more stops than this outside the modal is not one loom draws.
    for _ in 0..500 {
        if forward {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        if inside.contains_focused(window, cx) {
            return;
        }
    }
}
