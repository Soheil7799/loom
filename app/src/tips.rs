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
    /// The focus handles of elements whose tooltip shows on keyboard focus, by key.
    /// shortcut: never pruned (a few per project at most), prune by frame if keys ever grow.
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
/// focuses it (as gpui-base's): `el` tracks a focus handle kept under `key` (unique in the
/// window), which puts it in the tab order.
pub fn tip_focus<E: WithTooltip + InteractiveElement>(el: E, key: impl Into<SharedString>, text: impl Into<SharedString>, keys: Option<&str>, cx: &mut App) -> E {
    let Some(layer) = LAYER.with(|l| l.borrow().clone()) else { return el };
    let handle = HANDLES.with(|h| h.borrow_mut().entry(key.into()).or_insert_with(|| cx.focus_handle().tab_stop(true)).clone());
    el.track_focus(&handle).with_tooltip(&layer, tooltip(text, keys).focus(&handle))
}

fn tooltip(text: impl Into<SharedString>, keys: Option<&str>) -> Tooltip {
    let tooltip = Tooltip::new(text);
    match keys {
        Some(k) if !k.is_empty() => tooltip.keys(k.to_owned()),
        _ => tooltip,
    }
}
