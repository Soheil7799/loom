//! Two panes side by side with a divider between: dragged with the mouse, or moved with ←/→
//! once focused (Tab reaches it).

use gpui::{
    AnyView, Bounds, Context, Pixels, Role, Window, canvas, div, prelude::*, px,
};

use crate::theme::Theme;

/// The narrowest a side may get, as a share of the width.
const MIN_SHARE: f32 = 0.2;

pub struct Split {
    left: AnyView,
    right: AnyView,
    /// The left side's share of the width.
    share: f32,
    dragging: bool,
    bounds: Bounds<Pixels>,
}

impl Split {
    pub fn new(left: AnyView, right: AnyView) -> Split {
        Split { left, right, share: 0.5, dragging: false, bounds: Bounds::default() }
    }

    fn set_share(&mut self, share: f32, cx: &mut Context<Self>) {
        self.share = share.clamp(MIN_SHARE, 1.0 - MIN_SHARE);
        cx.notify();
    }
}

impl Render for Split {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let this = cx.entity().downgrade();
        div()
            .id("split")
            .size_full()
            .flex()
            .relative()
            .on_mouse_move(cx.listener(|s, e: &gpui::MouseMoveEvent, _, cx| {
                if s.dragging && s.bounds.size.width > px(0.) {
                    let share = (e.position.x - s.bounds.left()) / s.bounds.size.width;
                    s.set_share(share, cx);
                }
            }))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(|s, _, _, _| s.dragging = false))
            .child(canvas(move |bounds, _, cx| { this.update(cx, |s, _| s.bounds = bounds).ok(); }, |_, _, _, _| {}).absolute().size_full())
            .child(div().h_full().w(gpui::relative(self.share)).child(self.left.clone()))
            .child(
                div()
                    .id("divider")
                    .role(Role::Splitter)
                    .aria_label("Divider")
                    .aria_numeric_value((self.share * 100.0).round() as f64)
                    .aria_min_numeric_value((MIN_SHARE * 100.0) as f64)
                    .aria_max_numeric_value(((1.0 - MIN_SHARE) * 100.0) as f64)
                    .tab_index(0)
                    .w(px(5.))
                    .h_full()
                    .flex_shrink_0()
                    .cursor_col_resize()
                    .bg(if self.dragging { theme.accent } else { theme.line })
                    .hover(|s| s.bg(theme.accent))
                    .focus_visible(|s| s.bg(theme.accent))
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(|s, _, _, _| s.dragging = true))
                    .on_key_down(cx.listener(|s, e: &gpui::KeyDownEvent, _, cx| match e.keystroke.key.as_str() {
                        "left" => s.set_share(s.share - 0.05, cx),
                        "right" => s.set_share(s.share + 0.05, cx),
                        _ => {}
                    })),
            )
            .child(div().h_full().flex_1().min_w_0().child(self.right.clone()))
    }
}
