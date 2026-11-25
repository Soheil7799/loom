//! loom's window in GPUI: a client of loomd, as the GTK window is. For now it lists the agents.

mod agents;
mod chat;
mod devhooks;
mod gallery;

use gpui::{
    App, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions, actions, prelude::*, px,
    size,
};
use loom_core::api::{remote::Remote, socket};
use loom_core::window::conn;
use loom_ui::theme::Theme;

actions!(loom, [Quit]);

/// The app id when `LOOM_APP_ID` is unset: the same loom (and loomd) as the GTK window's.
const APP_ID: &str = "dev.shirvani.Loom";

fn main() {
    // LOOM_APP_ID: a separate instance (tests), with its own loomd, agents and settings.
    let app_id = std::env::var("LOOM_APP_ID").unwrap_or_else(|_| APP_ID.to_owned());
    // --gallery (debug builds): loom-ui's widgets, with no loomd.
    let gallery = cfg!(debug_assertions) && std::env::args().any(|a| a == "--gallery");
    gpui_platform::application().run(move |cx: &mut App| {
        // The core's futures and timers run on this thread, in GPUI's loop.
        let (foreground, background) = (cx.foreground_executor().clone(), cx.background_executor().clone());
        let later = foreground.clone();
        loom_core::rt::set_host(
            move |future| foreground.spawn(future).detach(),
            move |after, f| {
                let timer = background.timer(after);
                later
                    .spawn(async move {
                        timer.await;
                        f();
                    })
                    .detach();
            },
        );
        // loomd runs the agents; none runs: started now. During the port this window never
        // stops it (shortcut: the GTK window may be open too; take GTK's "stop loomd on close"
        // rule at the switch).
        let path = socket::socket_path(&app_id);
        if !gallery
            && socket::running(&path).is_none()
            && let Err(err) = conn::start_loomd(&path, &app_id)
        {
            eprintln!("loom: {err}");
            cx.quit();
            return;
        }
        if !gallery {
            conn::use_remote(Remote::connect(path, "loom window"));
        }
        loom_core::settings::init(&app_id);

        loom_ui::fonts::load(cx);
        let settings = loom_core::settings::get();
        cx.set_global(Theme::named(&settings.theme, settings.theme_mode != "light"));

        loom_ui::bind_keys(cx);
        chat::bind_keys(cx);
        agents::bind_keys(cx);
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
            titlebar: Some(TitlebarOptions { title: Some("loom".into()), ..Default::default() }),
            app_id: Some(app_id),
            ..Default::default()
        };
        // A window driven by tests is often unfocused (headless gamescope): keep its full frame
        // rate there, or timings measure GPUI's 30 fps cap for inactive windows.
        let options = if cfg!(debug_assertions) && std::env::var_os("LOOM_CONTROL").is_some() {
            WindowOptions { inactive_frame_interval: None, low_power_frame_interval: None, ..options }
        } else {
            options
        };
        if gallery {
            if let Err(err) = cx.open_window(options, |window, cx| cx.new(|cx| gallery::Gallery::new(window, cx))) {
                eprintln!("loom: no window: {err}");
                cx.quit();
            }
            return;
        }
        match cx.open_window(options, |window, cx| cx.new(|cx| agents::Agents::new(window, cx))) {
            Ok(window) => devhooks::start(window, cx),
            Err(err) => {
                eprintln!("loom: no window: {err}");
                cx.quit();
            }
        }
    });
}
