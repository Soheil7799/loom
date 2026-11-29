//! Tooltips, drawn by libnevis's tooltip layer (one per window, over everything): shown after
//! the pointer rests, at once while moving between neighbours (a grace period), and when the
//! keyboard focuses an element that gives its focus handle; Escape or a press puts one away.
//! The layer is the main window's, kept here for every view to reach without threading it
//! through (GPUI's views all live on the UI thread).

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::{App, AppContext, Entity, FocusHandle, InteractiveElement, SharedString, Window};
use libnevis::tooltip::{Tooltip, TooltipLayer, WithTooltip};
use loom_ui::theme::Theme;

thread_local! {
    static LAYER: RefCell<Option<Entity<TooltipLayer>>> = const { RefCell::new(None) };
    /// `handle`'s focus handles, by key (the sidebar's rows prune theirs: `retain`).
    static HANDLES: RefCell<HashMap<SharedString, FocusHandle>> = RefCell::new(HashMap::new());
}

/// The main window's layer, made once (its root view draws it as its last child).
pub fn layer(window: &mut Window, cx: &mut App) -> Entity<TooltipLayer> {
    if let Some(layer) = LAYER.with(|l| l.borrow().clone()) {
        return layer;
    }
    let style = crate::editor::style(&Theme::of(cx));
    let layer = cx.new(|cx| TooltipLayer::new(style, window, cx));
    LAYER.with(|l| *l.borrow_mut() = Some(layer.clone()));
    layer
}

/// The layer drawn in loom's look now (after the theme changed).
pub fn restyle(cx: &mut App) {
    if let Some(layer) = LAYER.with(|l| l.borrow().clone()) {
        let style = crate::editor::style(&Theme::of(cx));
        layer.update(cx, |l, cx| l.set_style(style, cx));
    }
}

/// `el` with tooltip `text` (and the `keys` that do the same, if any), shown while the
/// pointer rests on it.
pub fn tip<E: WithTooltip>(el: E, text: impl Into<SharedString>, keys: Option<&str>) -> E {
    let Some(layer) = LAYER.with(|l| l.borrow().clone()) else { return el };
    el.with_tooltip(&layer, tooltip(text, keys))
}

/// `el`, a control in the tab order, with its tooltip shown on hover and when the keyboard
/// focuses it (as gpui-base's): `el` tracks `handle`, which puts it in the tab order. Each
/// element on screen needs a handle of its own (a view drawn twice, two of them).
pub fn tip_focus<E: WithTooltip + InteractiveElement>(el: E, handle: &FocusHandle, text: impl Into<SharedString>, keys: Option<&str>) -> E {
    let el = el.track_focus(handle);
    let Some(layer) = LAYER.with(|l| l.borrow().clone()) else { return el };
    el.with_tooltip(&layer, tooltip(text, keys).focus(handle))
}

/// [`tip`] for an element named by its tooltip (an icon button): the text is its label too,
/// said once by a screen reader.
pub fn tip_label<E: WithTooltip>(el: E, text: impl Into<SharedString>, keys: Option<&str>) -> E {
    let Some(layer) = LAYER.with(|l| l.borrow().clone()) else { return named(el, text, keys) };
    el.with_tooltip_label(&layer, tooltip(text, keys))
}

/// [`tip_focus`] for an element named by its tooltip.
pub fn tip_focus_label<E: WithTooltip + InteractiveElement>(el: E, handle: &FocusHandle, text: impl Into<SharedString>, keys: Option<&str>) -> E {
    let el = el.track_focus(handle);
    let Some(layer) = LAYER.with(|l| l.borrow().clone()) else { return named(el, text, keys) };
    el.with_tooltip_label(&layer, tooltip(text, keys).focus(handle))
}

/// The focus handle of the window's one element called `key` (a button drawn once, by a
/// function with no view to keep it in), made the first time.
pub fn handle(key: impl Into<SharedString>, cx: &mut App) -> FocusHandle {
    HANDLES.with(|h| h.borrow_mut().entry(key.into()).or_insert_with(|| cx.focus_handle().tab_stop(true)).clone())
}

/// No layer (yet): the label and keys a tooltip would have given.
fn named<E: WithTooltip>(el: E, text: impl Into<SharedString>, keys: Option<&str>) -> E {
    let el = el.aria_label(text.into());
    match keys {
        Some(k) if !k.is_empty() => el.aria_keyshortcuts(k.to_owned()),
        _ => el,
    }
}

/// Only the handles whose key `keep` says.
pub fn retain(keep: impl Fn(&SharedString) -> bool) {
    HANDLES.with(|h| h.borrow_mut().retain(|k, _| keep(k)));
}

fn tooltip(text: impl Into<SharedString>, keys: Option<&str>) -> Tooltip {
    let tooltip = Tooltip::new(text);
    match keys {
        Some(k) if !k.is_empty() => tooltip.keys(k.to_owned()),
        _ => tooltip,
    }
}
