//! loom's menu: a list of commands in a popover, keyboard-first.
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

/// The check of the choice made: an asset of the app's (`mark-check`), as loom's fonts have none.
pub const CHECK: &str = "icons/mark-check.svg";

type Command = Rc<dyn Fn(&mut Window, &mut App)>;

/// Where a view keeps its open menu: the menu, and where it shows.
pub type Open = Option<(gpui::Entity<Menu>, crate::popover::Place)>;

/// `menu` shown at `at`, kept in the owner's `slot` until it closes; then `closed` runs (the
/// focus put back). Only this menu's own closing counts: a right click elsewhere may already
/// have opened the next one in its place.
pub fn show<V: 'static>(
    owner: &mut V,
    slot: fn(&mut V) -> &mut Open,
    menu: gpui::Entity<Menu>,
    at: impl Into<crate::popover::Place>,
    window: &mut Window,
    cx: &mut Context<V>,
    closed: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) {
    cx.subscribe_in(&menu, window, move |v, done, _: &DismissEvent, window, cx| {
        let open = slot(v);
        if open.as_ref().is_none_or(|(m, _)| m != done) {
            return;
        }
        *open = None;
        closed(v, window, cx);
        cx.notify();
    })
    .detach();
    *slot(owner) = Some((menu, at.into()));
    cx.notify();
}

/// A menu command running `f` on the entity behind `this` (if it is still there).
pub fn on<T: 'static>(this: &gpui::WeakEntity<T>, f: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static) -> impl Fn(&mut Window, &mut App) + 'static {
    let this = this.clone();
    move |window, cx| {
        this.update(cx, |t, cx| f(t, window, cx)).ok();
    }
}

/// One command: its label, its key (shown on the right), a line saying more under it, whether
/// it is a choice and the one made, whether it can run now, whether it destroys something
/// (drawn in the error colour), and whether a line goes above it.
struct Item {
    label: SharedString,
    command: Command,
    hint: Option<SharedString>,
    detail: Option<SharedString>,
    chosen: Option<bool>,
    enabled: bool,
    danger: bool,
    after_line: bool,
}

pub struct Menu {
    label: SharedString,
    items: Vec<Item>,
    /// The next item starts a new section (a line above it).
    section: bool,
    selected: usize,
    min_width: gpui::Pixels,
    scroll: gpui::ScrollHandle,
    focus_handle: FocusHandle,
    /// Opened by a key: shown at once (a fade would only slow a keyboard user down).
    keyed: bool,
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
        // Opened from a press on something focusable (a chip): that press focuses it after
        // this; the menu takes the keys back once the press is handled.
        cx.defer_in(window, |m: &mut Menu, window, cx| m.focus_handle.focus(window, cx));
        Menu { label: label.into(), items: Vec::new(), section: false, selected: 0, min_width: px(220.), scroll: gpui::ScrollHandle::new(), focus_handle, keyed: window.last_input_was_keyboard() }
    }

    /// Adds a command reading `label`.
    pub fn item(mut self, label: impl Into<SharedString>, run: impl Fn(&mut Window, &mut App) + 'static) -> Menu {
        let after_line = std::mem::take(&mut self.section) && !self.items.is_empty();
        self.items.push(Item { label: label.into(), command: Rc::new(run), hint: None, detail: None, chosen: None, enabled: true, danger: false, after_line });
        self
    }

    /// The last item's key, shown on its right.
    pub fn hint(mut self, key: impl Into<SharedString>) -> Menu {
        if let Some(item) = self.items.last_mut() {
            item.hint = Some(key.into());
        }
        self
    }

    /// A line under the last item, saying what it does.
    pub fn detail(mut self, text: impl Into<SharedString>) -> Menu {
        if let Some(item) = self.items.last_mut() {
            item.detail = Some(text.into());
        }
        self
    }

    /// The last item is one of a choice (a dropdown's), and whether it is the one made: that
    /// one is marked, and the menu opens on it.
    pub fn chosen(mut self, chosen: bool) -> Menu {
        if let Some(item) = self.items.last_mut() {
            item.chosen = Some(chosen);
        }
        if chosen {
            self.selected = self.items.len() - 1;
            self.scroll.scroll_to_item(self.selected);
        }
        self
    }

    /// At least `width` wide (a dropdown's menu as wide as the dropdown).
    pub fn min_width(mut self, width: gpui::Pixels) -> Menu {
        self.min_width = width;
        self
    }

    /// Whether the last item can run now (shown dimmed, skipped by the keys, when not).
    pub fn enabled(mut self, on: bool) -> Menu {
        if let Some(item) = self.items.last_mut() {
            item.enabled = on;
        }
        self
    }

    /// `enabled`, and when it can't run, `why` as its detail line ("Stop it first"), kept
    /// readable while the label dims. A detail it already has stays.
    pub fn enabled_because(self, on: bool, why: impl Into<SharedString>) -> Menu {
        let mut menu = self.enabled(on);
        if let Some(item) = menu.items.last_mut().filter(|i| !on && i.detail.is_none()) {
            item.detail = Some(why.into());
        }
        menu
    }

    /// The last item destroys something: drawn in the error colour.
    pub fn danger(mut self) -> Menu {
        if let Some(item) = self.items.last_mut() {
            item.danger = true;
        }
        self
    }

    /// The next item starts a new section, under a line.
    pub fn section(mut self) -> Menu {
        self.section = true;
        self
    }

    fn select(&mut self, at: usize, cx: &mut Context<Self>) {
        self.selected = at.min(self.items.len().saturating_sub(1));
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    /// The next item that can run, `by` steps (1 or -1) from the selected one, round the end.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.items.len() as isize;
        if n == 0 {
            return;
        }
        let mut at = self.selected as isize;
        for _ in 0..n {
            at = (at + by).rem_euclid(n);
            if self.items[at as usize].enabled {
                break;
            }
        }
        self.select(at as usize, cx);
    }

    fn run(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(at).filter(|i| i.enabled) else { return };
        let command = item.command.clone();
        cx.emit(DismissEvent);
        // After the menu's owner has handled its closing (and put the focus back): a command
        // that moves the focus (Rename's box, a dialog) keeps it.
        window.defer(cx, move |window, cx| command(window, cx));
    }
}

impl Render for Menu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // As tall as the window allows (its 8 px margins kept, and the menu's own padding):
        // only a menu longer than that scrolls.
        let room = (window.viewport_size().height - px(26.)).max(px(120.));
        // Opened on an item that can't run (the first one disabled): the first that can.
        if self.items.get(self.selected).is_some_and(|i| !i.enabled) {
            self.selected = self.items.iter().position(|i| i.enabled).unwrap_or(0);
        }
        let theme = Theme::of(cx);
        let count = self.items.len();
        // On the lit row, secondary text in `on_selected_quiet` (quiet falls under 4.5:1 there).
        let aside = |lit: bool| if lit { theme.on_selected_quiet() } else { theme.quiet };
        let menu = div()
            .id("menu")
            .role(Role::Menu)
            .aria_label(self.label.clone())
            .key_context("Menu")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|m, _: &Up, _, cx| m.step(-1, cx)))
            .on_action(cx.listener(|m, _: &Down, _, cx| m.step(1, cx)))
            .on_action(cx.listener(|m, _: &First, _, cx| {
                m.selected = m.items.len().saturating_sub(1);
                m.step(1, cx);
            }))
            .on_action(cx.listener(|m, _: &Last, _, cx| {
                m.selected = 0;
                m.step(-1, cx);
            }))
            .on_action(cx.listener(|m, _: &Run, window, cx| m.run(m.selected, window, cx)))
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(DismissEvent)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            .relative()
            .min_w(self.min_width)
            .p(px(4.))
            .rounded(px(8.))
            .border_1()
            // A pane-coloured menu over the pane-coloured island: the edge and shadow lift it.
            .border_color(theme.fg.opacity(0.12))
            .bg(theme.pane)
            .shadow_lg()
            // One longer than the window (fonts) scrolls, the selected item kept in view, its bar over it.
            .child(div().id("menu-items").flex().flex_col().max_h(room).overflow_y_scroll().track_scroll(&self.scroll).children(self.items.iter().enumerate().map(|(i, item)| {
                let lit = item.enabled && i == self.selected;
                // A dimmed item dims its label and key, not the line saying why.
                let dim = if item.enabled { 1. } else { 0.45 };
                let row = div()
                    .id(i)
                    .role(if item.chosen.is_some() { Role::MenuItemRadio } else { Role::MenuItem })
                    .aria_label(item.label.clone())
                    .when_some(item.chosen, |d, chosen| d.aria_toggled(if chosen { gpui::Toggled::True } else { gpui::Toggled::False }))
                    .when_some(item.detail.clone(), |d, text| d.aria_description(text))
                    .when_some(item.hint.clone(), |d, k| d.aria_keyshortcuts(k))
                    .aria_selected(i == self.selected)
                    .aria_position_in_set(i + 1)
                    .aria_size_of_set(count)
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(4.))
                    .when(item.danger, |d| d.text_color(theme.err))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            // The choice made: weight and a check, in the text's own colour
                            // (accent falls under 4.5:1 on the lit row in light themes).
                            .child(div().opacity(dim).when(item.chosen == Some(true), |d| d.font_weight(gpui::FontWeight::MEDIUM)).child(item.label.clone()))
                            .children(item.detail.clone().map(|text| div().text_size(px(12.)).text_color(aside(lit)).child(text))),
                    )
                    .when(item.chosen == Some(true), |d| d.child(gpui::svg().path(CHECK).size(px(crate::scale::MARK)).flex_shrink_0().text_color(theme.fg)))
                    .children(item.hint.clone().map(|k| div().opacity(dim).text_size(px(12.)).text_color(aside(lit)).child(k)));
                let row = if item.enabled {
                    // As gpui-kit's popup menu: the pointer moves the selection, so one row
                    // shows lit and Enter runs that one.
                    // (a destroying item lit in its own err tint: err text on `selected` falls
                    // under 4.5:1 in dark themes)
                    row.cursor_pointer()
                        .when(lit, |d| d.bg(if item.danger { theme.err_tint() } else { theme.selected() }))
                        .on_hover(cx.listener(move |m, hovered: &bool, _, cx| {
                            if *hovered && m.selected != i {
                                m.selected = i;
                                cx.notify();
                            }
                        }))
                        .active(|d| d.bg(theme.accent.opacity(0.32)))
                        .on_click(cx.listener(move |m, _, window, cx| m.run(i, window, cx)))
                } else {
                    // (a detail, as "File not found", already says why)
                    row.when(item.detail.is_none(), |d| d.aria_description("not available now"))
                };
                div()
                    .when(item.after_line, |d| d.child(div().mx(px(8.)).my(px(4.)).h(px(1.)).bg(theme.fg.opacity(0.1))))
                    .child(row)
            })))
            .child(libnevis::scrollbar::vertical("menu-bar", &self.scroll).color(theme.fg));
        // A fade only: placed above its button when there is no room below, a slide from
        // above would come from the wrong side.
        if self.keyed { menu.into_any_element() } else { crate::motion::fade_in(menu, "menu-in", 120).into_any_element() }
    }
}
