//! The window's own frame, drawn only when the compositor leaves it to the app (GNOME: no
//! server-side decorations for Wayland apps). Tiling compositors and KDE draw theirs, or none,
//! and loom adds nothing. As GPUI's `window_shadow` example and gpui-kit's title bar
//! (Longbridge, Apache-2.0, commit 1c59d66, `crates/component/src/title_bar.rs`): a strip that
//! moves the window (a double click maximizes it, a right click opens the window menu) with
//! minimize, maximize and close at its end; its free edges (not tiled) resize the window. A
//! window tiled on all four sides (a tiling compositor that answered client-side) gets no
//! strip, unless it is maximized (GNOME's: the strip has its restore and close).

use std::cell::Cell;

use gpui::{
    AnyElement, App, Bounds, CursorStyle, Decorations, DispatchPhase, HitboxBehavior, MouseButton, MouseDownEvent, Pixels, Point,
    ResizeEdge, Role, Size, Window, WindowControlArea, canvas, div, point, prelude::*, px,
};
use loom_ui::theme::Theme;

/// How far in from the window's edge a press resizes it.
const EDGE: Pixels = px(6.);
/// The title strip's height, and its buttons' width (none of their corners resize).
const STRIP: Pixels = px(32.);
const BUTTON: Pixels = px(44.);

thread_local! {
    /// A press on the strip waits to move the window until the pointer moves (Zed's title
    /// bar): moved at once, the compositor would take the release and a double click.
    static PRESSED: Cell<bool> = const { Cell::new(false) };
}

/// `content` as the window's whole body, under a title strip when the window draws its own
/// frame.
pub fn wrap(content: impl IntoElement, window: &mut Window, cx: &mut App) -> AnyElement {
    // (debug builds: `LOOM_NO_FRAME` keeps test windows' coordinates as they were)
    let off = cfg!(debug_assertions) && std::env::var_os("LOOM_NO_FRAME").is_some();
    let Decorations::Client { tiling } = window.window_decorations() else {
        return content.into_any_element();
    };
    if off {
        return content.into_any_element();
    }
    let all_tiled = tiling.top && tiling.bottom && tiling.left && tiling.right;
    if all_tiled && !window.is_maximized() {
        return content.into_any_element();
    }
    let theme = Theme::of(cx);
    let buttons = 1 + usize::from(window.window_controls().minimize) + usize::from(window.window_controls().maximize);
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(title_bar(&theme, window))
        .child(div().flex_1().min_h_0().child(content))
        .when(!all_tiled, |d| d.child(resize_edges(tiling, BUTTON * buttons as f32)))
        .into_any_element()
}

fn title_bar(theme: &Theme, window: &Window) -> impl IntoElement {
    let controls = window.window_controls();
    let maximized = window.is_maximized();
    div()
        .id("title-bar")
        .role(Role::TitleBar)
        .aria_label("loom")
        .window_control_area(WindowControlArea::Drag)
        .h(STRIP)
        .flex_shrink_0()
        .flex()
        .items_center()
        .pl(px(12.))
        .bg(theme.sidebar)
        .border_b_1()
        .border_color(theme.line)
        .on_mouse_down(MouseButton::Left, |e, _, _| PRESSED.set(e.click_count == 1))
        .on_mouse_up(MouseButton::Left, |_, _, _| PRESSED.set(false))
        .on_mouse_down_out(|_, _, _| PRESSED.set(false))
        .on_mouse_move(|e, window, _| {
            if PRESSED.replace(false) && e.pressed_button == Some(MouseButton::Left) {
                window.start_window_move();
            }
        })
        .on_mouse_down(MouseButton::Right, |e, window, _| window.show_window_menu(e.position))
        .on_click(|e, window, _| {
            if e.click_count() == 2 {
                window.zoom_window();
            }
        })
        .child(div().flex_1().text_size(px(12.)).text_color(theme.quiet).child("loom"))
        .when(controls.minimize, |d| d.child(button("window-minimize", "Minimize", crate::icons::MINIMIZE, WindowControlArea::Min, theme, |window| window.minimize_window())))
        .when(controls.maximize, |d| {
            let (label, icon) = if maximized { ("Restore", crate::icons::RESTORE) } else { ("Maximize", crate::icons::MAXIMIZE) };
            d.child(button("window-maximize", label, icon, WindowControlArea::Max, theme, |window| window.zoom_window()))
        })
        .child(button("window-close", "Close", crate::icons::CLOSE, WindowControlArea::Close, theme, |window| window.remove_window()))
}

/// A window button: not a tab stop (the window's own keys, Super+↑ or Alt+F4, do the same).
fn button(id: &'static str, label: &'static str, icon: &'static str, area: WindowControlArea, theme: &Theme, press: fn(&mut Window)) -> impl IntoElement {
    let close = area == WindowControlArea::Close;
    let hover = if close { theme.err } else { theme.fg.opacity(0.08) };
    // On Close's red the × takes the filled buttons' text colour (white on dark-theme red was
    // 2.7:1; on_accent on err is 6.5:1 and up, tested in loom-ui's theme.rs).
    let on_err = theme.on_accent;
    let icon = crate::icons::icon(icon, theme.quiet, 14.).when(close, |i| i.group_hover(id, move |s| s.text_color(on_err)));
    div()
        .id(id)
        .group(id)
        .role(Role::Button)
        .aria_label(label)
        .window_control_area(area)
        .w(BUTTON)
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |d| d.bg(hover))
        // Its press is its own: not the strip's move.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            press(window);
        })
        .child(icon)
}

/// The window's free edges and corners, over everything but the window buttons (`buttons`
/// wide at the strip's end): the pointer's shape there, and a press resizes the window.
/// shortcut: the edges lie inside the window (a press there is not the content's); GPUI's
/// window_shadow puts them in a transparent inset, worth it if a 6 px band is missed.
fn resize_edges(tiling: gpui::Tiling, buttons: Pixels) -> impl IntoElement {
    canvas(
        |_, window, _| window.insert_hitbox(Bounds::new(point(px(0.), px(0.)), window.viewport_size()), HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let edge = edge_at(window.mouse_position(), window.viewport_size(), tiling, buttons);
            if let Some(edge) = edge {
                window.set_cursor_style(cursor(edge), &hitbox);
            }
            window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && e.button == MouseButton::Left
                    && let Some(edge) = edge_at(e.position, window.viewport_size(), tiling, buttons)
                {
                    window.start_window_resize(edge);
                    cx.stop_propagation();
                }
            });
            // Onto an edge, along it (another corner) or off it: drawn again, for the pointer's shape.
            window.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, window, _| {
                if phase == DispatchPhase::Bubble && edge_at(e.position, window.viewport_size(), tiling, buttons) != edge {
                    window.refresh();
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

/// The edge or corner at `p` in a window of `size`, its tiled sides left out, the window
/// buttons (`buttons` wide at the top right) too.
fn edge_at(p: Point<Pixels>, size: Size<Pixels>, tiling: gpui::Tiling, buttons: Pixels) -> Option<ResizeEdge> {
    if p.y < STRIP && p.x > size.width - buttons {
        return None;
    }
    let (left, right) = (!tiling.left && p.x < EDGE, !tiling.right && p.x > size.width - EDGE);
    let (top, bottom) = (!tiling.top && p.y < EDGE, !tiling.bottom && p.y > size.height - EDGE);
    Some(match (top, bottom, left, right) {
        (true, _, true, _) => ResizeEdge::TopLeft,
        (true, _, _, true) => ResizeEdge::TopRight,
        (_, true, true, _) => ResizeEdge::BottomLeft,
        (_, true, _, true) => ResizeEdge::BottomRight,
        (true, ..) => ResizeEdge::Top,
        (_, true, ..) => ResizeEdge::Bottom,
        (_, _, true, _) => ResizeEdge::Left,
        (_, _, _, true) => ResizeEdge::Right,
        _ => return None,
    })
}

fn cursor(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_and_corners_resize_the_middle_does_not() {
        let (size, free, buttons) = (gpui::size(px(800.), px(600.)), gpui::Tiling::default(), px(132.));
        let at = |x: f32, y: f32, tiling| edge_at(point(px(x), px(y)), size, tiling, buttons);
        assert_eq!(at(2., 2., free), Some(ResizeEdge::TopLeft));
        assert_eq!(at(400., 598., free), Some(ResizeEdge::Bottom));
        assert_eq!(at(797., 300., free), Some(ResizeEdge::Right));
        assert_eq!(at(400., 300., free), None);
        assert_eq!(at(797., 2., free), None, "the close button's corner closes");
        let left_half = gpui::Tiling { left: true, top: true, bottom: true, right: false };
        assert_eq!(at(2., 300., left_half), None, "a tiled side does not resize");
        assert_eq!(at(797., 300., left_half), Some(ResizeEdge::Right), "the free side does");
    }
}
