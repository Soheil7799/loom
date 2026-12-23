//! The settings pages' building blocks: the sheet of sections, rows, switches, dropdowns,
//! the theme cards, text boxes, and the marks the palette jumps to.

use super::*;


/// A page as Obsidian's: sections, each a heading over a box of rows parted by hairlines.
/// `section` starts the next; `child` adds a row to the box open (a first one has no heading).
pub(super) struct Sheet {
    done: Vec<gpui::AnyElement>,
    rows: Vec<gpui::AnyElement>,
    theme: Theme,
}

impl Sheet {
    pub(super) fn new(theme: &Theme) -> Sheet {
        Sheet { done: Vec::new(), rows: Vec::new(), theme: *theme }
    }

    /// The box open, closed (none when it has no rows).
    pub(super) fn close_box(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        let line = self.theme.fg.opacity(0.07);
        // A page that starts with a box (no heading): the room a heading would leave.
        if self.done.is_empty() {
            self.done.push(div().h(px(16.)).into_any_element());
        }
        let rows = std::mem::take(&mut self.rows).into_iter().enumerate().map(|(i, row)| div().px(px(6.)).py(px(4.)).when(i > 0, |d| d.border_t_1().border_color(line)).child(row));
        self.done.push(div().flex().flex_col().rounded(px(10.)).bg(self.theme.fg.opacity(0.035)).border_1().border_color(line).px(px(8.)).py(px(4.)).children(rows).into_any_element());
    }

    /// A new section: `title` over a box of its own.
    pub(super) fn section(mut self, title: impl Into<SharedString>) -> Sheet {
        self.close_box();
        let title = title.into();
        self.done.push(div().id(title.clone()).role(Role::Heading).aria_label(title.clone()).aria_level(3).pl(px(4.)).pt(px(24.)).pb(px(8.)).font_weight(FontWeight::MEDIUM).child(title).into_any_element());
        self
    }

    /// A row in the open box.
    pub(super) fn child(mut self, row: impl IntoElement) -> Sheet {
        self.rows.push(row.into_any_element());
        self
    }

    pub(super) fn finish(mut self) -> Div {
        self.close_box();
        div().w_full().max_w(px(680.)).mx_auto().flex().flex_col().children(self.done)
    }
}

/// The scroll offset `y` of a list in `view` once `mark` (window coordinates) is in view: as
/// little moved as will do; a mark taller than the view shows from its top.
pub(super) fn revealed(y: gpui::Pixels, view: gpui::Bounds<gpui::Pixels>, mark: gpui::Bounds<gpui::Pixels>) -> gpui::Pixels {
    if mark.top() < view.top() {
        y + (view.top() - mark.top())
    } else if mark.bottom() > view.bottom() {
        y - (mark.bottom() - view.bottom()).min(mark.top() - view.top())
    } else {
        y
    }
}

/// A heading over the settings' pages in their list.
pub(super) fn nav_heading(title: &'static str, theme: &Theme) -> Div {
    div().px(px(8.)).pb(px(4.)).text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(theme.quiet).child(title)
}

/// A row with a switch for setting `name` (and its line from SWITCH_NOTES, if it has one).
pub(super) fn switch_row(name: &'static str, label: &'static str, on: bool, theme: &Theme) -> impl IntoElement {
    let note = super::SWITCH_NOTES.iter().find(|(n, _)| *n == name).map(|(_, note)| *note);
    let row = div()
        .id(name)
        .role(Role::Switch)
        .aria_label(label)
        .when_some(note, |d, note| d.aria_description(note))
        .aria_toggled(if on { gpui::Toggled::True } else { gpui::Toggled::False })
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(12.))
        .min_h(px(40.))
        .px(px(8.))
        .py(px(4.))
        .rounded(px(8.))
        .cursor_pointer()
        .hover(|d| d.bg(theme.hover()))
        .on_click(move |_, _, _| Settings::set(name, json!(!on)))
        .child(div().flex_1().min_w_0().flex().flex_col().child(label).when_some(note, |d, note| d.child(div().text_size(px(12.)).text_color(theme.quiet).child(note))))
        .child(switch_knob(on, theme));
    focus::ring(row, theme)
}

/// A switch's track and knob, on or off (drawn only: its row or button takes the clicks).
pub(super) fn switch_knob(on: bool, theme: &Theme) -> Div {
    div()
        .w(px(34.))
        .h(px(18.))
        .flex_shrink_0()
        .rounded_full()
        .p(px(2.))
        .flex()
        .when(on, |d| d.justify_end())
        .bg(if on { theme.accent } else { theme.fg.opacity(0.16) })
        .child(div().size(px(14.)).rounded_full().bg(if on { theme.on_accent } else { theme.quiet }))
}

/// A row of the column: what it sets (and a line on it) on the left, its control on the right.
pub(super) fn control_row(label: &'static str, note: &'static str, control: impl IntoElement, theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .min_h(px(40.))
        .px(px(10.))
        .py(px(4.))
        .child(div().flex_1().min_w_0().flex().flex_col().child(label).when(!note.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(theme.quiet).child(note))))
        .child(control)
}

/// The usage brake for one plan window: unattended runs and schedules wait while it is used
/// to `percent` or more; − and + in steps of 5, 0 is Off.
pub(super) fn brake_row(name: &'static str, label: &'static str, percent: u64, theme: &Theme) -> Div {
    // The value last asked for, read as each click lands: two clicks before loomd's answer
    // redraws the row make two steps, not one.
    let asked = std::rc::Rc::new(std::cell::Cell::new(percent));
    let set = move |by: i64| {
        let asked = asked.clone();
        move |_: &mut Window, _: &mut App| {
            let to = (asked.get() as i64 + by).clamp(0, 100) as u64;
            asked.set(to);
            Settings::set(name, json!(to));
        }
    };
    let said = if percent == 0 { "Off".to_owned() } else { format!("at {percent}%") };
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .py(px(6.))
        .child(div().flex_1().child(label))
        .child(small(format!("{name}-less"), "−", theme, set(-5)).aria_label(format!("{label}: brake 5% lower")))
        .child(div().id(name).role(Role::Status).aria_label(format!("{label}: brake {said}")).child(said))
        .child(small(format!("{name}-more"), "+", theme, set(5)).aria_label(format!("{label}: brake 5% higher")))
}

/// A segmented control for setting `name`: (value, label) each, the current one chosen.
pub(super) fn segmented(name: &'static str, label: &'static str, focus: &FocusHandle, options: &[(&'static str, &'static str)], current: &str) -> Segmented {
    let at = options.iter().position(|(v, _)| *v == current).unwrap_or(0);
    let values: Vec<&'static str> = options.iter().map(|(v, _)| *v).collect();
    Segmented::new(name, label, focus, options.iter().map(|(_, l)| SharedString::from(*l)).collect(), at, move |i, _, _| Settings::set(name, json!(values[i])))
}

/// The theme `id`'s colours, as a little window: the sidebar, a conversation and its box.
pub(super) fn theme_preview(t: &Theme) -> Div {
    let line = |w: f32, c: gpui::Hsla| div().w(px(w)).h(px(4.)).rounded_full().bg(c);
    div()
        .w_full()
        .h(px(96.))
        .flex()
        .bg(t.window)
        .child(
            div()
                .w(px(44.))
                .h_full()
                .bg(t.sidebar)
                .p(px(6.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(div().px(px(3.)).py(px(3.)).rounded(px(3.)).bg(t.accent.opacity(0.24)).child(line(22., t.fg)))
                .child(div().px(px(3.)).child(line(26., t.quiet)))
                .child(div().px(px(3.)).child(line(18., t.quiet))),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .bg(t.pane)
                .p(px(8.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(div().flex().justify_end().child(div().px(px(6.)).py(px(4.)).rounded(px(4.)).bg(t.bubble).child(line(40., t.fg))))
                .child(line(80., t.fg.opacity(0.8)))
                .child(line(56., t.quiet))
                .child(div().flex_1())
                .child(div().h(px(14.)).rounded(px(4.)).border_1().border_color(t.line).flex().justify_end().p(px(2.)).child(div().w(px(16.)).h_full().rounded(px(2.)).bg(t.accent))),
        )
}

impl Settings {
    /// Control `name`'s focus handle (one of `CONTROLS`).
    pub(super) fn control(&self, name: &str) -> &FocusHandle {
        self.controls.iter().find(|(n, _)| *n == name).map(|(_, focus)| focus).expect("a control named in CONTROLS")
    }

    /// The themes as cards, three a row, each drawn in its own colours: a radio group, the
    /// arrows moving between the cards.
    pub(super) fn theme_grid(&self, themes: Vec<(String, String, Theme)>, current: &str, theme: &Theme, window: &Window) -> impl IntoElement {
        let focus = self.control("theme");
        let ring = loom_ui::choice::ring_shows(focus, window);
        let at = themes.iter().position(|(id, ..)| id == current).unwrap_or(0);
        let count = themes.len();
        let ids: Vec<String> = themes.iter().map(|(id, ..)| id.clone()).collect();
        let pick: loom_ui::choice::OnPick = std::rc::Rc::new(move |i, _, _| Settings::set("theme", json!(ids[i])));
        let grid = div().id("theme").role(Role::RadioGroup).aria_label("Theme").track_focus(focus);
        loom_ui::choice::keys(grid, at, count, COLUMNS as isize, &pick).px(px(8.)).flex().flex_wrap().gap(px(10.)).children(themes.into_iter().enumerate().map(|(i, (_, name, colours))| {
            let chosen = i == at;
            let (pick, focus) = (pick.clone(), focus.clone());
            div()
                .id(i)
                .role(Role::RadioButton)
                .aria_label(name.clone())
                .aria_toggled(if chosen { gpui::Toggled::True } else { gpui::Toggled::False })
                .aria_position_in_set(i + 1)
                .aria_size_of_set(count)
                .when(chosen, |d| d.aria_active_descendant())
                .w(px(172.))
                .p(px(2.))
                .rounded(px(12.))
                // The keyboard's ring, outside the chosen card's own.
                .border_2()
                .border_color(if chosen && ring { theme.accent.opacity(0.7) } else { gpui::transparent_black() })
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    focus.focus(window, cx);
                    pick(i, window, cx);
                })
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(theme_preview(&colours).rounded(px(8.)).overflow_hidden().border_2().border_color(if chosen { theme.accent } else { theme.fg.opacity(0.1) }))
                .child(div().px(px(2.)).pb(px(2.)).text_size(px(13.)).truncate().text_color(if chosen { theme.fg } else { theme.quiet }).when(chosen, |d| d.font_weight(FontWeight::MEDIUM)).child(name))
        }))
    }

    /// A dropdown for setting `name`: the choice made (or `shown`), on a button opening the
    /// menu of `choices` under it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn dropdown(&self, name: &'static str, label: &'static str, choices: Vec<Choice>, current: &str, shown: Option<String>, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = shown.or_else(|| choices.iter().find(|c| c.0 == current).map(|c| c.1.clone())).unwrap_or_else(|| current.to_owned());
        let open = self.menu.is_some() && self.menu_of == name;
        let bounds = std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::default()));
        let placed = bounds.clone();
        let current = current.to_owned();
        let button = div()
            .id(name)
            .role(Role::Button)
            .aria_label(format!("{label}: {shown}"))
            .aria_expanded(open)
            .track_focus(self.control(name))
            .relative()
            .flex_shrink_0()
            .w(px(240.))
            .h(px(32.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(px(6.))
            .bg(theme.hover())
            .cursor_pointer()
            .hover(|d| d.bg(theme.pressed()))
            .on_click(cx.listener(move |s, _, window, cx| {
                s.open_menu(name, label, &choices, &current, bounds.get(), window, cx);
            }))
            .child(div().flex_1().min_w_0().truncate().child(shown))
            .child(crate::icons::icon(crate::icons::CHEVRON_DOWN, theme.quiet, loom_ui::scale::ICON))
            // Where it is drawn, for its menu to open under it.
            .child(gpui::canvas(move |b, _, _| placed.set(b), |_, _, _, _| {}).absolute().inset_0());
        self.mark(name, focus::ring(button, theme))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_menu(&mut self, name: &'static str, label: &'static str, choices: &[Choice], current: &str, at: gpui::Bounds<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        // A number setting's choices are saved as numbers (loomd keeps each setting's kind).
        let number = self.values()[name].is_number();
        let menu = cx.new(|cx| {
            choices.iter().fold(Menu::new(label, window, cx).min_width(px(240.)), |menu, (value, text, detail)| {
                let (saved, chosen) = (value.clone(), value == current);
                let saved = if number { saved.parse::<u64>().map(serde_json::Value::from).unwrap_or_default() } else { json!(saved) };
                let menu = menu.item(text.clone(), move |_, _| Settings::set(name, saved.clone())).chosen(chosen);
                if detail.is_empty() { menu } else { menu.detail(*detail) }
            })
        });
        self.menu_of = name;
        loom_ui::menu::show(self, |s| &mut s.menu, menu, at, window, cx, move |s, window, cx| s.control(name).focus(window, cx));
    }

    /// The box of the text setting `name`.
    pub(super) fn field(&self, name: &'static str) -> Div {
        let input = self.fields.iter().find(|(n, ..)| *n == name).map(|(_, input, _)| input.clone()).expect("a field made in Settings::new");
        self.mark(name, input)
    }

    /// `el`, the control of setting `name`, its place recorded as it is drawn (for the palette's
    /// jump to it).
    pub(super) fn mark(&self, name: &'static str, el: impl IntoElement) -> Div {
        let marks = self.marks.clone();
        div().relative().child(el).child(gpui::canvas(move |b, _, _| { marks.borrow_mut().insert(name, b); }, |_, _, _, _| {}).absolute().inset_0())
    }

    /// The control the palette jumped to, scrolled into view once drawn (tried each frame
    /// until then: a page just shown has no marks yet).
    pub(super) fn reveal_marked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((name, left)) = self.reveal else { return };
        let (view, mark) = (self.page_scroll.bounds(), self.marks.borrow().get(name).copied());
        // Marks are the last frame's: this frame's drawing makes them again (a control hidden
        // since is not found).
        self.marks.borrow_mut().clear();
        let Some(mark) = mark.filter(|_| view.size.height > px(0.)) else {
            self.reveal = left.checked_sub(1).map(|left| (name, left));
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            return;
        };
        let offset = self.page_scroll.offset();
        self.page_scroll.set_offset(gpui::point(offset.x, revealed(offset.y, view, mark)));
        self.reveal = None;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_mark_is_scrolled_just_into_view() {
        use super::revealed;
        use gpui::{Bounds, point, px, size};
        let view = Bounds::new(point(px(0.), px(100.)), size(px(400.), px(300.)));
        let at = |top: f32, h: f32| Bounds::new(point(px(0.), px(top)), size(px(100.), px(h)));
        assert_eq!(revealed(px(0.), view, at(150., 40.)), px(0.), "in view: stays");
        assert_eq!(revealed(px(-200.), view, at(60., 40.)), px(-160.), "above: down by 40");
        assert_eq!(revealed(px(0.), view, at(420., 40.)), px(-60.), "below: up until its bottom shows");
        assert_eq!(revealed(px(0.), view, at(350., 500.)), px(-250.), "taller than the view: its top at the top");
    }
}
