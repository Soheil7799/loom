//! loom's menu: a list of commands in a popover, keyboard-first like the GTK window's menus.
//! ↑/↓ move, Home/End jump, Enter runs, Esc closes; a click runs an item. The owner opens it
//! (a right click, the Menu key, Shift+F10) where it should appear and drops it on `Dismissed`.

use std::rc::Rc;

use gpui::{
    App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, KeyBinding, Role, SharedString,
    Window, actions, div, prelude::*, px,
};

use crate::theme::Theme;

actions!(menu, [Up, Down, First, Last, Run, Close]);

pub fn bind_keys(cx: &mut App) {
    let context = Some("Menu");
    cx.bind_keys([
        KeyBinding::new("up", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("home", First, context),
        KeyBinding::new("end", Last, context),
        KeyBinding::new("enter", Run, context),
        KeyBinding::new("space", Run, context),
        KeyBinding::new("escape", Close, context),
    ]);
}

type Command = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct Menu {
    label: SharedString,
    items: Vec<(SharedString, Command)>,
    selected: usize,
    focus_handle: FocusHandle,
}

impl EventEmitter<DismissEvent> for Menu {}

impl Focusable for Menu {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Menu {
    /// A menu called `label` (for screen readers), focused at once.
    pub fn new(label: impl Into<SharedString>, window: &mut Window, cx: &mut Context<Self>) -> Menu {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        Menu { label: label.into(), items: Vec::new(), selected: 0, focus_handle }
    }

    /// Adds a command reading `label`.
    pub fn item(mut self, label: impl Into<SharedString>, run: impl Fn(&mut Window, &mut App) + 'static) -> Menu {
        self.items.push((label.into(), Rc::new(run)));
        self
    }

    fn select(&mut self, at: usize, cx: &mut Context<Self>) {
        self.selected = at.min(self.items.len().saturating_sub(1));
        cx.notify();
    }

    fn run(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, command)) = self.items.get(at) else { return };
        let command = command.clone();
        cx.emit(DismissEvent);
        command(window, cx);
    }
}

impl Render for Menu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let count = self.items.len();
        div()
            .id("menu")
            .role(Role::Menu)
            .aria_label(self.label.clone())
            .key_context("Menu")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|m, _: &Up, _, cx| m.select((m.selected + m.items.len().max(1) - 1) % m.items.len().max(1), cx)))
            .on_action(cx.listener(|m, _: &Down, _, cx| m.select((m.selected + 1) % m.items.len().max(1), cx)))
            .on_action(cx.listener(|m, _: &First, _, cx| m.select(0, cx)))
            .on_action(cx.listener(|m, _: &Last, _, cx| m.select(usize::MAX, cx)))
            .on_action(cx.listener(|m, _: &Run, window, cx| m.run(m.selected, window, cx)))
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(DismissEvent)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            .flex()
            .flex_col()
            .min_w(px(180.))
            .p(px(4.))
            .rounded(px(10.))
            .border_1()
            .border_color(theme.line)
            .bg(theme.pane)
            .shadow_md()
            .children(self.items.iter().enumerate().map(|(i, (label, _))| {
                div()
                    .id(i)
                    .role(Role::MenuItem)
                    .aria_label(label.clone())
                    .aria_selected(i == self.selected)
                    .aria_position_in_set(i + 1)
                    .aria_size_of_set(count)
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(i == self.selected, |d| d.bg(theme.bubble))
                    .hover(|d| d.bg(theme.bubble))
                    .on_click(cx.listener(move |m, _, window, cx| m.run(i, window, cx)))
                    .child(label.clone())
            }))
    }
}
