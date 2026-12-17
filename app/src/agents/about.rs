//! The about dialog.

use super::*;

impl Agents {
    /// The about dialog: which loom this is.
    pub fn about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let version = format!("loom {} · Claude Code", env!("CARGO_PKG_VERSION"));
        let text = format!("{TAGLINE}. By shirvani.dev. {version}. GPL-3.0-or-later; GPUI by Zed Industries (Apache-2.0).");
        // The lockup: the wordmark, who made it, what it is, which.
        let body = move |theme: &Theme| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .py(px(8.))
                .child(gpui::img(wordmark(theme.window.l < 0.5)).h(px(75.)).w(px(170.)).object_fit(gpui::ObjectFit::Contain))
                .child(
                    div()
                        .id("about-by")
                        .mt(px(6.))
                        .flex()
                        .gap(px(4.))
                        .text_color(theme.quiet)
                        .child("by")
                        .child(
                            loom_ui::focus::ring(div(), theme)
                                .id("about-site")
                                .role(Role::Link)
                                .aria_label("shirvani.dev")
                                .tab_index(0)
                                .text_color(theme.fg)
                                .underline()
                                .cursor_pointer()
                                .on_click(|_, _, cx| cx.open_url("https://shirvani.dev"))
                                .child("shirvani.dev"),
                        ),
                )
                .child(div().mt(px(14.)).text_color(theme.quiet).child(TAGLINE))
                .child(div().mt(px(18.)).font(fonts::font(fonts::MONO, FontWeight::NORMAL)).text_size(px(12.)).text_color(theme.quiet).child(version.clone()))
                .into_any_element()
        };
        let dialog = cx.new(|cx| loom_ui::dialog::Dialog::new("About loom", text, cx).body(body).button("Close", |_, _| {}, cx));
        self.show_dialog(dialog, window, cx);
    }
}
