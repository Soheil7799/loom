//! A chip: a small rounded label, a choice to click or a state to show (a mode, an option).

use std::rc::Rc;

use gpui::{App, ElementId, Role, SharedString, Window, div, prelude::*, px};

use crate::theme::Theme;

type OnClick = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Chip {
    id: ElementId,
    label: SharedString,
    selected: bool,
    on_click: Option<OnClick>,
}

impl Chip {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Chip {
        Chip { id: id.into(), label: label.into(), selected: false, on_click: None }
    }

    pub fn selected(mut self, selected: bool) -> Chip {
        self.selected = selected;
        self
    }

    /// Makes it a button (in the Tab order, Enter or a click runs `f`).
    pub fn on_click(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Chip {
        self.on_click = Some(Rc::new(f));
        self
    }
}

impl RenderOnce for Chip {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::of(cx);
        let chip = div()
            .id(self.id)
            .aria_label(self.label.clone())
            .px(px(10.))
            .py(px(2.))
            .rounded_full()
            .border_1()
            .text_size(px(12.))
            .border_color(if self.selected { theme.accent } else { theme.line })
            .text_color(if self.selected { theme.accent } else { theme.quiet })
            .child(self.label);
        match self.on_click {
            Some(f) => {
                let on_key = f.clone();
                chip.role(Role::Button)
                    .aria_selected(self.selected)
                    .tab_index(0)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.fg.opacity(0.06))).active(|s| s.bg(theme.fg.opacity(0.12)))
                    .focus_visible(move |s| s.border_color(theme.accent.opacity(0.7)))
                    .on_click(move |_, window, cx| f(window, cx))
                    .on_key_down(move |e, window, cx| {
                        if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                            on_key(window, cx);
                            cx.stop_propagation();
                        }
                    })
            }
            None => chip.role(Role::Label),
        }
    }
}
