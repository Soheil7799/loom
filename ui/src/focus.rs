//! Moving keyboard focus: Tab and Shift+Tab, through every element with a tab stop. Bound in
//! the `Window` key context (each window's root names it): a binding with no context would
//! match at the focused element itself and beat every more specific one (a chat's Tab).

use gpui::{App, InteractiveElement, KeyBinding, Styled, Window, actions};

use crate::theme::Theme;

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

/// As gpui-base's `advance_focus`: GPUI's tab order can cycle short of the whole window, so
/// the walk ends at the first stop seen twice, and with no stop reachable inside, the modal's
/// own handle takes the focus rather than leaving it outside.
fn step_within(inside: &gpui::FocusHandle, forward: bool, window: &mut Window, cx: &mut App) {
    let advance = |window: &mut Window, cx: &mut App| if forward { window.focus_next(cx) } else { window.focus_prev(cx) };
    advance(window, cx);
    let mut seen = Vec::new();
    while !inside.contains_focused(window, cx) {
        let focused = window.focused(cx);
        if seen.contains(&focused) {
            inside.focus(window, cx);
            return;
        }
        seen.push(focused);
        advance(window, cx);
    }
}

/// A keyboard-focus ring on `el`: a 2 px border, transparent until focus comes by keys, so
/// nothing moves when it shows. Take 2 px off the element's padding to keep its size.
pub fn ring<E: InteractiveElement + Styled>(el: E, theme: &Theme) -> E {
    ring_filled(el, false, theme)
}

/// `ring` for an element that may be `filled` with the accent: there the ring takes the
/// colour of its text, as the accent ring would vanish into the fill.
pub fn ring_filled<E: InteractiveElement + Styled>(el: E, filled: bool, theme: &Theme) -> E {
    let ring = if filled { theme.on_accent } else { theme.accent.opacity(0.7) };
    el.border_2().border_color(gpui::transparent_black()).focus_visible(move |d| d.border_color(ring))
}
