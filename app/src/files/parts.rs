//! Small pieces the panel's tools share: icon buttons, header rows, empty lines, the reader box.

use super::*;

pub(super) fn rgb([r, g, b]: [u8; 3]) -> Hsla {
    gpui::Rgba { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }.into()
}

/// A small icon button (a header's): its `id`, what it does (its label and tooltip), its icon,
/// and what a click, Enter or Space does.
pub(super) fn icon_button(id: &'static str, label: &'static str, icon: &'static str, theme: &Theme, cx: &mut App, press: impl Fn(&mut Window, &mut App) + 'static) -> gpui::Stateful<gpui::Div> {
    let press = std::rc::Rc::new(press);
    let on_key = press.clone();
    let hover = theme.fg.opacity(0.06);
    loom_ui::focus::ring(div(), theme)
        .id(id)
        .role(Role::Button)
        .tab_index(0)
        .key_context("Button")
        .on_action(move |_: &loom_ui::button::Press, window, cx| on_key(window, cx))
        .on_click(move |_, window, cx| press(window, cx))
        .p(px(2.))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(move |d| d.bg(hover))
        .map(|d| crate::tips::tip_focus_label(d, &crate::tips::handle(id, cx), label, None))
        .child(crate::icons::icon(icon, theme.quiet, 16.))
}

/// A tab's header row: what it shows on the left, its buttons on the right.
pub(super) fn header_row(theme: &Theme) -> gpui::Div {
    div().flex().items_center().gap(px(4.)).h(px(32.)).flex_shrink_0().pl(px(12.)).pr(px(8.)).text_size(px(12.)).text_color(theme.quiet)
}

/// A quiet line saying why a tab is empty.
pub(super) fn empty(text: &'static str, theme: &Theme) -> gpui::AnyElement {
    div().px(px(12.)).py(px(8.)).text_size(px(13.)).text_color(theme.quiet).child(text).into_any_element()
}

/// The box a file, diff or commit is read in, under a tab's list.
pub(super) fn reader(theme: &Theme) -> gpui::Div {
    div().flex_1().min_h_0().flex().flex_col().mx(px(8.)).mb(px(8.)).mt(px(4.)).rounded(px(8.)).bg(theme.sidebar).overflow_hidden()
}
