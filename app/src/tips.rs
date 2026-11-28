//! Tooltips, drawn by libnevis's tooltip layer (one per window, over everything): shown after
//! the pointer rests, at once while moving between neighbours (a grace period), and when the
//! keyboard focuses an element that gives its focus handle; Escape or a press puts one away.
//! The layer is the main window's, kept here for every view to reach without threading it
//! through (GPUI's views all live on the UI thread).

use std::cell::RefCell;

use gpui::{App, AppContext, Entity, SharedString, Window};
use libnevis::tooltip::{Tooltip, TooltipLayer, WithTooltip};
use loom_ui::theme::Theme;

thread_local! {
    static LAYER: RefCell<Option<Entity<TooltipLayer>>> = const { RefCell::new(None) };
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

/// `el` with tooltip `text` (and the `keys` that do the same, if any).
pub fn tip<E: WithTooltip>(el: E, text: impl Into<SharedString>, keys: Option<&str>) -> E {
    let Some(layer) = LAYER.with(|l| l.borrow().clone()) else { return el };
    let tooltip = Tooltip::new(text);
    let tooltip = match keys {
        Some(k) if !k.is_empty() => tooltip.keys(k.to_owned()),
        _ => tooltip,
    };
    el.with_tooltip(&layer, tooltip)
}
