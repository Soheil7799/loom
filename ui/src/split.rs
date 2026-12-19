//! Two panes side by side with a divider between: dragged with the mouse, or moved with ←/→
//! once focused (Tab reaches it); a double click puts it back in the middle.
//!
//! As gpui-base's resize handle: once pressed, the drag follows the pointer anywhere in the
//! window and ends on any release, inside the split or not.

use gpui::{
    AnyView, Bounds, Context, DispatchPhase, FocusHandle, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Role,
    Window, canvas, div, prelude::*, px,
};

use crate::theme::Theme;

/// The narrowest a side may get, as a share of the width.
const MIN_SHARE: f32 = 0.2;
/// And in pixels: narrower, a side is cut at its edge rather than squeezed.
const MIN_SIDE: f32 = 240.;

pub struct Split {
    left: AnyView,
    right: AnyView,
    /// The left side's share of the width.
    share: f32,
    dragging: bool,
    bounds: Bounds<Pixels>,
    divider: FocusHandle,
}

impl Split {
    pub fn new(left: AnyView, right: AnyView, cx: &mut Context<Self>) -> Split {
        Split { left, right, share: 0.5, dragging: false, bounds: Bounds::default(), divider: cx.focus_handle().tab_stop(true) }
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
        let follow = this.clone();
        div()
            .id("split")
            .size_full()
            .flex()
            .relative()
            .overflow_hidden()
            .child(canvas(move |bounds, _, cx| { this.update(cx, |s, _| s.bounds = bounds).ok(); }, move |_, _, window, _| {
                // Window-wide while dragging: a pointer outside the split still moves it, and
                // a release anywhere ends it.
                let moved = follow.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    // Only while dragging (not on every move in the window).
                    if !moved.upgrade().is_some_and(|s| s.read(cx).dragging) {
                        return;
                    }
                    moved.update(cx, |s, cx| {
                        if e.pressed_button != Some(MouseButton::Left) {
                            s.dragging = false;
                            cx.notify();
                        } else if s.bounds.size.width > px(0.) {
                            s.set_share((e.position.x - s.bounds.left()) / s.bounds.size.width, cx);
                        }
                    })
                    .ok();
                });
                let released = follow.clone();
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && e.button == MouseButton::Left {
                        released.update(cx, |s, cx| {
                            if s.dragging {
                                s.dragging = false;
                                cx.notify();
                            }
                        })
                        .ok();
                    }
                });
            }).absolute().size_full())
            // Each side kept to its own width: what overflows one never paints over the other.
            .child(div().h_full().w(gpui::relative(self.share)).min_w(px(MIN_SIDE)).overflow_hidden().child(self.left.clone()))
            .child(
                div()
                    .id("divider")
                    .role(Role::Splitter)
                    .aria_label("Divider")
                    .aria_numeric_value((self.share * 100.0).round() as f64)
                    .aria_min_numeric_value((MIN_SHARE * 100.0) as f64)
                    .aria_max_numeric_value(((1.0 - MIN_SHARE) * 100.0) as f64)
                    .track_focus(&self.divider)
                    .w(px(5.))
                    .h_full()
                    .flex_shrink_0()
                    .cursor_col_resize()
                    .bg(if self.dragging { theme.accent } else { theme.line })
                    .hover(|s| s.bg(theme.accent))
                    .focus_visible(|s| s.bg(theme.accent))
                    .on_mouse_down(MouseButton::Left, cx.listener(|s, e: &gpui::MouseDownEvent, window, cx| {
                        s.divider.focus(window, cx);
                        if e.click_count >= 2 {
                            s.dragging = false;
                            s.set_share(0.5, cx);
                        } else {
                            s.dragging = true;
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }))
                    .on_key_down(cx.listener(|s, e: &gpui::KeyDownEvent, _, cx| {
                        let share = match e.keystroke.key.as_str() {
                            "left" => s.share - 0.05,
                            "right" => s.share + 0.05,
                            "home" => MIN_SHARE,
                            "end" => 1.0 - MIN_SHARE,
                            _ => return,
                        };
                        s.set_share(share, cx);
                        cx.stop_propagation();
                    })),
            )
            .child(div().h_full().flex_1().min_w(px(MIN_SIDE)).overflow_hidden().child(self.right.clone()))
    }
}
