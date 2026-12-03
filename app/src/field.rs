//! loom's text boxes: libnevis's `Input` (word keys, undo, click-drag by words and lines,
//! Persian lines, IME, the primary selection, screen-reader runs), made in loom's look and with
//! loom's defaults: several lines (Shift+Enter adds one), Enter submits and empties the box,
//! growing to eight rows. Its colours follow loom's theme as it changes.

use gpui::{AppContext, Context, Entity, SharedString};
pub use libnevis::input::{Input, InputEvent};
use loom_ui::theme::Theme;

/// How a box behaves beyond loom's defaults.
#[derive(Clone, Copy, Default)]
pub struct Kind {
    /// Enter keeps the text (a settings field: Enter saves it; an empty one can be saved).
    pub kept: bool,
    /// Drawn without its own box (its owner draws one around it: the message box).
    pub bare: bool,
    /// One line only (an address).
    pub one_line: bool,
}

/// A box called `label` (for screen readers), saying `placeholder` while empty, owned by the
/// view of `cx` (its colours follow the theme for as long as both are there).
pub fn new<V: 'static>(label: impl Into<SharedString>, placeholder: impl Into<SharedString>, cx: &mut Context<V>) -> Entity<Input> {
    make(label, placeholder, Kind::default(), cx)
}

/// A box that keeps its text on Enter (a settings field).
pub fn kept<V: 'static>(label: impl Into<SharedString>, placeholder: impl Into<SharedString>, cx: &mut Context<V>) -> Entity<Input> {
    make(label, placeholder, Kind { kept: true, ..Kind::default() }, cx)
}

pub fn make<V: 'static>(label: impl Into<SharedString>, placeholder: impl Into<SharedString>, kind: Kind, cx: &mut Context<V>) -> Entity<Input> {
    let style = crate::editor::style(&Theme::of(cx));
    let (label, placeholder) = (label.into(), placeholder.into());
    let input = cx.new(|cx| {
        let input = Input::new(cx)
            .label(label)
            .placeholder(placeholder)
            .style(style)
            .multi_line(!kind.one_line)
            .submit_on_enter(true)
            .keep_on_submit(kind.kept)
            .bare(kind.bare);
        // (auto_grow makes a box several lines again)
        if kind.one_line { input } else { input.auto_grow(1, 8) }
    });
    let weak = input.downgrade();
    cx.observe_global::<Theme>(move |_, cx| {
        let style = crate::editor::style(&Theme::of(cx));
        weak.update(cx, |i, cx| i.set_style(style, cx)).ok();
    })
    .detach();
    input
}
