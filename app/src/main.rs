//! loom's window in GPUI: a client of loomd, as the GTK window is. Empty for now.

use gpui::{
    App, Bounds, Context, KeyBinding, Role, TitlebarOptions, Window, WindowBounds, WindowOptions,
    actions, div, prelude::*, px, rgb, size,
};

actions!(loom, [Quit]);

/// The app id when `LOOM_APP_ID` is unset: the same loom (and loomd) as the GTK window's.
const APP_ID: &str = "dev.shirvani.Loom";

struct Shell;

impl Render for Shell {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("loom")
            .role(Role::Application)
            .aria_label("loom")
            .size_full()
            .bg(rgb(0x14161c))
    }
}

fn main() {
    // LOOM_APP_ID: a separate instance (tests), with its own loomd, agents and settings.
    let app_id = std::env::var("LOOM_APP_ID").unwrap_or_else(|_| APP_ID.to_owned());
    gpui_platform::application().run(move |cx: &mut App| {
        cx.bind_keys([KeyBinding::new("ctrl-q", Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1260.), px(860.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("loom".into()),
                ..Default::default()
            }),
            app_id: Some(app_id),
            ..Default::default()
        };
        cx.open_window(options, |_, cx| cx.new(|_| Shell))
            .expect("open loom's window");
    });
}
