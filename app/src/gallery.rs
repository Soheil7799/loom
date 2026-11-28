//! `loom-gpui --gallery` (debug builds): every loom-ui widget in one window, to click through,
//! check keyboard focus and type Persian into.

use gpui::{
    App, Context, DismissEvent, Entity, FocusHandle, FontWeight, KeyBinding, Pixels, Point, Role,
    SharedString, Window, actions, div, point, prelude::*, px,
};
use loom_ui::button::Button;
use loom_ui::chip::Chip;
use loom_ui::dialog::Dialog;
use loom_ui::menu::Menu;
use loom_ui::split::Split;
use crate::field::{Input, InputEvent};
use gpui::Focusable as _;
use loom_ui::theme::Theme;
use loom_ui::toast::Toast;
use loom_ui::{focus, fonts, popover, scroll};

actions!(gallery, [OpenMenu]);

/// The gallery's own key: the Menu key or Shift+F10 opens the menu, as in the GTK window.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("menu", OpenMenu, None), KeyBinding::new("shift-f10", OpenMenu, None)]);
}

/// A pane of the split demo.
struct Pane(&'static str);

impl Render for Pane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p(px(10.)).bg(Theme::of(cx).pane).child(self.0)
    }
}

pub struct Gallery {
    tooltips: Entity<libnevis::tooltip::TooltipLayer>,
    input: Entity<Input>,
    send: FocusHandle,
    cancel: FocusHandle,
    more: FocusHandle,
    ask: FocusHandle,
    notice: FocusHandle,
    menu: Option<(Entity<Menu>, Point<Pixels>)>,
    dialog: Option<Entity<Dialog>>,
    toast: Option<Entity<Toast>>,
    split: Entity<Split>,
    chip: usize,
    /// What the last press or Enter did.
    said: SharedString,
}

impl Gallery {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Gallery {
        let input = crate::field::new("Message", "پیامی بنویسید… or type in English", cx);
        cx.subscribe(&input, |gallery, _, e: &InputEvent, cx| {
            let InputEvent::Submit(text) = e else { return };
            gallery.said = format!("Submitted: {text}").into();
            cx.notify();
        })
        .detach();
        let focus = input.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        let split = cx.new(|cx| Split::new(cx.new(|_| Pane("Left pane")).into(), cx.new(|_| Pane("Right pane")).into(), cx));
        let stop = |cx: &mut Context<Self>| cx.focus_handle().tab_stop(true);
        Gallery {
            tooltips: crate::tips::layer(window, cx),
            input,
            send: stop(cx),
            cancel: stop(cx),
            more: stop(cx),
            ask: stop(cx),
            notice: stop(cx),
            menu: None,
            dialog: None,
            toast: None,
            split,
            chip: 0,
            said: "Nothing yet".into(),
        }
    }

    /// The menu, at `at` (the pointer, or below the focused control for the keyboard).
    fn open_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let said = move |what: &'static str| {
            let this = this.clone();
            move |_: &mut Window, cx: &mut App| {
                this.update(cx, |g, cx| g.pressed(what, cx)).ok();
            }
        };
        let menu = cx.new(|cx| Menu::new("Actions", window, cx).item("Rename", said("Rename")).item("Duplicate", said("Duplicate")).item("Close", said("Close")));
        cx.subscribe_in(&menu, window, |g, _, _: &DismissEvent, window, cx| {
            g.menu = None;
            g.more.focus(window, cx);
            cx.notify();
        })
        .detach();
        self.menu = Some((menu, at));
        cx.notify();
    }

    fn open_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let (keep, close) = (this.clone(), this);
        let dialog = cx.new(|cx| {
            Dialog::new("Close the agent?", "Its conversation is kept; Ctrl+Shift+T reopens it.", cx)
                .button("Keep it", move |_, cx| { keep.update(cx, |g, cx| g.pressed("Keep it", cx)).ok(); }, cx)
                .button("Close", move |_, cx| { close.update(cx, |g, cx| g.pressed("Close", cx)).ok(); }, cx)
        });
        cx.subscribe_in(&dialog, window, |g, _, _: &DismissEvent, window, cx| {
            g.dialog = None;
            g.ask.focus(window, cx);
            cx.notify();
        })
        .detach();
        dialog.update(cx, |d, cx| d.focus_first(window, cx));
        self.dialog = Some(dialog);
        cx.notify();
    }

    fn show_toast(&mut self, cx: &mut Context<Self>) {
        let toast = cx.new(|cx| Toast::new("Saved: a toast, read out by screen readers", cx));
        cx.subscribe(&toast, |g, _, _: &DismissEvent, cx| {
            g.toast = None;
            cx.notify();
        })
        .detach();
        self.toast = Some(toast);
        cx.notify();
    }

    fn pressed(&mut self, what: &str, cx: &mut Context<Self>) {
        self.said = format!("Pressed: {what}").into();
        cx.notify();
    }
}

impl Render for Gallery {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let this = cx.entity().downgrade();
        let press = move |what: &'static str| {
            let this = this.clone();
            move |_: &mut Window, cx: &mut gpui::App| {
                this.update(cx, |g, cx| g.pressed(what, cx)).ok();
            }
        };
        let heading = |text: &'static str| div().id(text).role(Role::Heading).font_weight(FontWeight::BOLD).child(text);
        let this = cx.entity().downgrade();
        let (menu_this, dialog_this, toast_this) = (this.clone(), this.clone(), this.clone());
        div()
            .id("gallery")
            .key_context("Window")
            .relative()
            .on_action(cx.listener(|g, _: &OpenMenu, window, cx| g.open_menu(point(px(220.), px(200.)), window, cx)))
            .role(Role::Application)
            .aria_label("loom widget gallery")
            .on_action(focus::next)
            .on_action(focus::previous)
            .size_full()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(24.))
            .bg(theme.window)
            .text_color(theme.fg)
            .font(fonts::font(fonts::SANS, FontWeight::NORMAL))
            .text_size(px(14.))
            .child(heading("Text input (Enter submits, Shift+Enter: a new line)"))
            .child(self.input.clone())
            .child(heading("Buttons (Tab moves focus; Enter or Space presses)"))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(Button::new("send", "Send", &self.send, press("Send")).primary())
                    .child(Button::new("cancel", "Cancel", &self.cancel, press("Cancel")))
                    .child(div().id("more-tip").map(|d| crate::tips::tip(d, "Rename, duplicate or close", Some("Menu key, Shift+F10"))).child(Button::new("more", "More…", &self.more, move |window, cx| {
                        menu_this.update(cx, |g, cx| g.open_menu(window.mouse_position(), window, cx)).ok();
                    })))
                    .child(Button::new("ask", "Ask…", &self.ask, move |window, cx| {
                        dialog_this.update(cx, |g, cx| g.open_dialog(window, cx)).ok();
                    }))
                    .child(Button::new("notice", "Toast", &self.notice, move |_, cx| {
                        toast_this.update(cx, |g, cx| g.show_toast(cx)).ok();
                    })),
            )
            .child(heading("Chips (Tab, then Enter or Space)"))
            .child(div().flex().gap(px(6.)).children(["Default", "Plan", "Accept edits"].into_iter().enumerate().map(|(i, mode)| {
                let this = this.clone();
                Chip::new(("mode", i), mode).selected(self.chip == i).on_click(move |_, cx| {
                    this.update(cx, |g, cx| {
                        g.chip = i;
                        cx.notify();
                    })
                    .ok();
                })
            })))
            .child(heading("Split (drag the divider, or Tab to it and ←/→)"))
            .child(div().h(px(80.)).rounded(px(8.)).overflow_hidden().child(self.split.clone()))
            .child(div().id("said").role(Role::Status).text_color(theme.quiet).child(self.said.clone()))
            .child(heading("Scroll area"))
            .child(
                scroll::area("rows", "Rows")
                    .h(px(140.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.line)
                    .bg(theme.pane)
                    .children((1..=60).map(|i| {
                        let text = if i % 3 == 0 { format!("ردیف {i}: متن فارسی") } else { format!("Row {i}") };
                        div().px(px(12.)).py(px(6.)).child(text)
                    })),
            )
            .children(self.menu.as_ref().map(|(menu, at)| popover::at(*at, menu.clone())))
            .children(self.dialog.clone())
            .children(self.toast.clone())
            .child(self.tooltips.clone())
    }
}
