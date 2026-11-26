//! A picker: type to filter a list, ↑/↓ to choose, Enter to take, Esc to leave (Ctrl+K: go to
//! an agent). Filtering keeps the items whose label holds every typed word, case ignored.

use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, KeyBinding, Role, SharedString, Window,
    actions, div, prelude::*, px,
};
use loom_ui::text_input::TextInput;
use loom_ui::theme::Theme;

actions!(picker, [Up, Down, Take, Close]);

pub fn bind_keys(cx: &mut App) {
    let context = Some("Picker");
    cx.bind_keys([
        KeyBinding::new("up", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("escape", Close, context),
        // At the filter itself, ahead of its own Enter (which sends nothing while it is empty).
        KeyBinding::new("enter", Take, Some("Picker > TextInput")),
    ]);
}

/// An item was taken: its id.
pub struct Picked(pub String);

pub struct Picker {
    title: SharedString,
    items: Vec<(String, String)>,
    input: Entity<TextInput>,
    selected: usize,
    /// Asking for words, not choosing: Enter with nothing listed takes what was typed.
    asking: bool,
}

impl EventEmitter<Picked> for Picker {}
impl EventEmitter<DismissEvent> for Picker {}

/// The items whose label holds every word of `query` (case ignored), in their order.
pub fn filter<'a>(items: &'a [(String, String)], query: &str) -> Vec<&'a (String, String)> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    items.iter().filter(|(_, label)| {
        let label = label.to_lowercase();
        words.iter().all(|w| label.contains(w.as_str()))
    }).collect()
}

impl Picker {
    /// A picker called `title` over `items` (id, label), its filter focused.
    pub fn new(title: impl Into<SharedString>, items: Vec<(String, String)>, window: &mut Window, cx: &mut Context<Self>) -> Picker {
        Picker::make(title.into(), "Type to filter, ↑/↓ to choose, Enter to go", items, false, window, cx)
    }

    /// A box asking for words (`placeholder` says which): Enter takes them (as `Picked`).
    pub fn ask(title: impl Into<SharedString>, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Picker {
        Picker::make(title.into(), placeholder, Vec::new(), true, window, cx)
    }

    fn make(title: SharedString, placeholder: &'static str, items: Vec<(String, String)>, asking: bool, window: &mut Window, cx: &mut Context<Self>) -> Picker {
        let input = cx.new(|cx| TextInput::new(title.clone(), placeholder, cx));
        cx.observe(&input, |picker, _, cx| {
            picker.selected = 0;
            cx.notify();
        })
        .detach();
        let focus = input.read(cx).focus_handle.clone();
        focus.focus(window, cx);
        Picker { title, items, input, selected: 0, asking }
    }

    /// More items, at the end (they arrived later: past conversations).
    pub fn extend(&mut self, more: Vec<(String, String)>, cx: &mut Context<Self>) {
        self.items.extend(more);
        cx.notify();
    }

    fn shown(&self, cx: &App) -> Vec<(String, String)> {
        filter(&self.items, &self.input.read(cx).content).into_iter().cloned().collect()
    }

    fn take(&mut self, cx: &mut Context<Self>) {
        match self.shown(cx).get(self.selected) {
            Some((id, _)) => cx.emit(Picked(id.clone())),
            None if self.asking => {
                let words = self.input.read(cx).content.trim().to_owned();
                if !words.is_empty() {
                    cx.emit(Picked(words));
                }
            }
            None => cx.emit(DismissEvent),
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.shown(cx).len().max(1) as isize;
        self.selected = (self.selected as isize + by).rem_euclid(count) as usize;
        cx.notify();
    }
}

impl Render for Picker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let shown = self.shown(cx);
        div()
            .id("picker")
            .role(Role::Dialog)
            .aria_label(self.title.clone())
            .key_context("Picker")
            .on_action(cx.listener(|p, _: &Up, _, cx| p.step(-1, cx)))
            .on_action(cx.listener(|p, _: &Down, _, cx| p.step(1, cx)))
            .on_action(cx.listener(|p, _: &Take, _, cx| p.take(cx)))
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(DismissEvent)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            .w(px(520.))
            // As tall as what it lists, not the overlay.
            .self_start()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(8.))
            .rounded(px(12.))
            .bg(theme.window)
            .border_1()
            .border_color(theme.line)
            .shadow_lg()
            .child(self.input.clone())
            .child(
                div().id("picked").role(Role::ListBox).aria_label(self.title.clone()).flex().flex_col().max_h(px(360.)).overflow_y_scroll().children(shown.into_iter().enumerate().map(|(i, (id, label))| {
                    div()
                        .id(SharedString::from(format!("pick-{id}")))
                        .role(Role::ListBoxOption)
                        .aria_label(label.clone())
                        .aria_selected(i == self.selected)
                        .px(px(10.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(i == self.selected, |d| d.bg(theme.bubble))
                        .hover(|d| d.bg(theme.pane))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(Picked(id.clone()))))
                        .child(label)
                })),
            )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_word_must_be_in_the_label() {
        let items = vec![("1".into(), "Fix tests · loom".into()), ("2".into(), "بررسی کد · loom".into()), ("3".into(), "Docs · site".into())];
        let ids = |q: &str| super::filter(&items, q).iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
        assert_eq!(ids("loom"), ["1", "2"]);
        assert_eq!(ids("FIX loom"), ["1"]);
        assert_eq!(ids("بررسی"), ["2"]);
        assert_eq!(ids(""), ["1", "2", "3"]);
    }
}
