//! Picking one of a few: a segmented control (2–3 short options) and a slider over stops.
//! Each is one tab stop (its focus handle kept by the owner); the arrows, Home and End move the
//! choice, which is made at once. The owner keeps the value and draws it again.

use std::rc::Rc;

use gpui::{App, Div, ElementId, FocusHandle, KeyBinding, MouseButton, Role, SharedString, Stateful, Window, actions, div, prelude::*, px};

use crate::theme::Theme;

actions!(choice, [Back, Forward, Up, Down, First, Last]);

pub fn bind_keys(cx: &mut App) {
    let context = Some("Choice");
    cx.bind_keys([
        KeyBinding::new("left", Back, context),
        KeyBinding::new("right", Forward, context),
        KeyBinding::new("up", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("home", First, context),
        KeyBinding::new("end", Last, context),
    ]);
}

/// What picking option `i` does.
pub type OnPick = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// The arrows on `el`, a choice of `count` with `at` chosen: ←/→ one back or on, ↓ `down`
/// on (a grid's row, or -1 where up raises, as a slider), ↑ as far back, Home/End the ends.
pub fn keys(el: Stateful<Div>, at: usize, count: usize, down: isize, pick: &OnPick) -> Stateful<Div> {
    let by = |by: isize| {
        let pick = pick.clone();
        move |window: &mut Window, cx: &mut App| {
            let to = at as isize + by;
            if (0..count as isize).contains(&to) && to as usize != at {
                pick(to as usize, window, cx);
            }
        }
    };
    let (back, forward, up, down, first, last) = (by(-1), by(1), by(-down), by(down), by(-(at as isize)), by(count as isize - 1 - at as isize));
    el.key_context("Choice")
        .on_action(move |_: &Back, window, cx| back(window, cx))
        .on_action(move |_: &Forward, window, cx| forward(window, cx))
        .on_action(move |_: &Up, window, cx| up(window, cx))
        .on_action(move |_: &Down, window, cx| down(window, cx))
        .on_action(move |_: &First, window, cx| first(window, cx))
        .on_action(move |_: &Last, window, cx| last(window, cx))
}

/// Whether `focus` has the focus, come by the keyboard (when its ring shows).
pub fn ring_shows(focus: &FocusHandle, window: &Window) -> bool {
    focus.is_focused(window) && window.last_input_was_keyboard()
}

/// A segmented control: a radio group of short options side by side, the chosen one filled.
#[derive(IntoElement)]
pub struct Segmented {
    id: ElementId,
    label: SharedString,
    focus: FocusHandle,
    options: Vec<SharedString>,
    at: usize,
    pick: OnPick,
}

impl Segmented {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, focus: &FocusHandle, options: Vec<SharedString>, at: usize, pick: impl Fn(usize, &mut Window, &mut App) + 'static) -> Segmented {
        Segmented { id: id.into(), label: label.into(), focus: focus.clone(), options, at, pick: Rc::new(pick) }
    }
}

impl RenderOnce for Segmented {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::of(cx);
        let ring = ring_shows(&self.focus, window);
        let count = self.options.len();
        let group = div().id(self.id).role(Role::RadioGroup).aria_label(self.label).track_focus(&self.focus);
        keys(group, self.at, count, 1, &self.pick)
            .flex_shrink_0()
            .flex()
            .h(px(28.))
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(6.))
            .bg(theme.fg.opacity(0.06))
            .children(self.options.into_iter().enumerate().map(|(i, text)| {
                let chosen = i == self.at;
                let (pick, focus) = (self.pick.clone(), self.focus.clone());
                div()
                    .id(i)
                    .role(Role::RadioButton)
                    .aria_label(text.clone())
                    .aria_toggled(if chosen { gpui::Toggled::True } else { gpui::Toggled::False })
                    .aria_position_in_set(i + 1)
                    .aria_size_of_set(count)
                    .when(chosen, |d| d.aria_active_descendant())
                    .min_w(px(72.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .border_2()
                    .border_color(if chosen && ring { theme.accent.opacity(0.7) } else { gpui::transparent_black() })
                    .text_size(px(13.))
                    .cursor_pointer()
                    .when(chosen, |d| d.bg(theme.selected()).font_weight(gpui::FontWeight::MEDIUM))
                    .when(!chosen, |d| d.text_color(theme.quiet).hover(|d| d.bg(theme.fg.opacity(0.06)).text_color(theme.fg)))
                    .on_click(move |_, window, cx| {
                        focus.focus(window, cx);
                        pick(i, window, cx);
                    })
                    .child(text)
            }))
    }
}

/// A slider over `stops` evenly spaced stops, with a readout of the value on its right.
#[derive(IntoElement)]
pub struct Slider {
    id: ElementId,
    label: SharedString,
    focus: FocusHandle,
    stops: usize,
    at: usize,
    /// The value as a number (for screen readers) and as read (`100%`).
    value: f64,
    readout: SharedString,
    /// The value's lowest and highest (screen readers say where it sits between them).
    range: (f64, f64),
    pick: OnPick,
}

impl Slider {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, focus: &FocusHandle, stops: usize, at: usize, pick: impl Fn(usize, &mut Window, &mut App) + 'static) -> Slider {
        Slider { id: id.into(), label: label.into(), focus: focus.clone(), stops, at, value: at as f64, readout: SharedString::default(), range: (0., stops.saturating_sub(1) as f64), pick: Rc::new(pick) }
    }

    /// The value it stands for, as a number and as read beside it.
    pub fn value(mut self, value: f64, readout: impl Into<SharedString>) -> Slider {
        self.value = value;
        self.readout = readout.into();
        self
    }

    /// The value's lowest and highest, in the unit `value` is in.
    pub fn range(mut self, low: f64, high: f64) -> Slider {
        self.range = (low, high);
        self
    }
}

/// The track's width, and the knob's.
const TRACK: f32 = 200.;
const KNOB: f32 = 16.;

impl RenderOnce for Slider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::of(cx);
        let ring = ring_shows(&self.focus, window);
        let cell = TRACK / self.stops.max(1) as f32;
        let filled = cell * self.at as f32;
        let el = div()
            .id(self.id)
            .role(Role::Slider)
            .aria_label(self.label)
            .aria_numeric_value(self.value)
            .aria_min_numeric_value(self.range.0)
            .aria_max_numeric_value(self.range.1)
            .aria_value(self.readout.clone())
            .track_focus(&self.focus);
        keys(el, self.at, self.stops, -1, &self.pick)
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .relative()
                    .w(px(TRACK))
                    .h(px(24.))
                    .flex()
                    .child(div().absolute().left(px(cell / 2.)).right(px(cell / 2.)).top(px(11.)).h(px(2.)).rounded_full().bg(theme.fg.opacity(0.16)))
                    .child(div().absolute().left(px(cell / 2.)).w(px(filled)).top(px(11.)).h(px(2.)).rounded_full().bg(theme.accent))
                    .children((0..self.stops).map(|i| {
                        let (press, drag, focus) = (self.pick.clone(), self.pick.clone(), self.focus.clone());
                        let at = self.at;
                        let mark = if i == at {
                            // The knob, parted from the track by the pane's colour; the keyboard's
                            // ring around that.
                            div().flex_shrink_0().p(px(1.)).rounded_full().border_2().border_color(if ring { theme.accent.opacity(0.7) } else { gpui::transparent_black() }).child(div().size(px(KNOB + 4.)).rounded_full().border_2().border_color(theme.pane).bg(theme.accent))
                        } else {
                            div().size(px(6.)).rounded_full().bg(if i < at { theme.accent } else { theme.fg.opacity(0.3) })
                        };
                        div()
                            .id(i)
                            .flex_1()
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                focus.focus(window, cx);
                                press(i, window, cx);
                            })
                            // Dragged across: the stop under the pointer.
                            .on_mouse_move(move |e, window, cx| {
                                if e.pressed_button == Some(MouseButton::Left) && i != at {
                                    drag(i, window, cx);
                                }
                            })
                            .child(mark)
                    })),
            )
            .child(div().min_w(px(44.)).text_size(px(13.)).text_color(theme.quiet).child(self.readout))
    }
}
