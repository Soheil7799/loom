//! The cheatsheet (Ctrl+/): every shortcut, by what it is for (loom-proto's table).
//! Esc or Ctrl+/ closes it.

use gpui::{App, Context, DismissEvent, EventEmitter, FocusHandle, KeyBinding, Role, ScrollHandle, Window, actions, div, linear_color_stop, linear_gradient, prelude::*, px};
use loom_proto::shortcuts::SECTIONS;
use loom_ui::theme::Theme;

actions!(cheatsheet, [Close]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some("Cheatsheet"))]);
}

pub struct Cheatsheet {
    focus_handle: FocusHandle,
    scroll: ScrollHandle,
}

impl EventEmitter<DismissEvent> for Cheatsheet {}

impl Cheatsheet {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Cheatsheet {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        Cheatsheet { focus_handle, scroll: ScrollHandle::new() }
    }
}

impl Render for Cheatsheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        // As tall as the window allows, 60 px clear above and below.
        let tallest = (window.viewport_size().height - px(120.)).max(px(200.));
        // More below (as last laid out): the bottom fades, so a cut row reads as "scroll".
        // (Not laid out yet on the first frame: a second one is asked for.)
        if self.scroll.bounds().size.height == px(0.) {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let max = self.scroll.max_offset().y;
        let more = max > px(1.) && self.scroll.offset().y > -max + px(1.);
        let sections = div()
            .id("cheatsheet-sections")
            .track_scroll(&self.scroll)
            .overflow_y_scroll()
            .max_h(tallest)
            .p(px(20.))
            .flex()
            .flex_wrap()
            .gap(px(24.))
            .children(SECTIONS.iter().map(|(title, shortcuts)| {
                div()
                    .id(*title)
                    .role(Role::List)
                    .aria_label(*title)
                    .w(px(390.))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(div().pb(px(4.)).font_weight(gpui::FontWeight::SEMIBOLD).child(*title))
                    .children(shortcuts.iter().map(|(keys, what)| {
                        div()
                            .flex()
                            .gap(px(12.))
                            .text_size(px(13.))
                            .child(div().w(px(150.)).flex_shrink_0().text_color(theme.accent).child(*keys))
                            .child(div().flex_1().min_w_0().text_color(theme.fg).child(*what))
                    }))
            }));
        div()
            .id("cheatsheet")
            .role(Role::Dialog)
            .aria_label("Keyboard shortcuts")
            .key_context("Cheatsheet")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(DismissEvent)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            .relative()
            // As tall as its sections, not the overlay.
            .self_start()
            .w(px(860.))
            .overflow_hidden()
            .rounded(px(12.))
            .bg(theme.window)
            .border_1()
            .border_color(theme.line)
            .shadow_lg()
            .child(sections)
            .when(more, |d| {
                d.child(div().absolute().bottom_0().left_0().right_0().h(px(48.)).bg(linear_gradient(180., linear_color_stop(theme.window.opacity(0.), 0.), linear_color_stop(theme.window, 1.))))
            })
    }
}
