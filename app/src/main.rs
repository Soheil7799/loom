//! loom's window in GPUI: a client of loomd, as the GTK window is. For now it lists the agents.

mod agents;
mod board;
mod browser;
mod chat;
mod diffview;
mod editor;
mod field;
mod frame;
mod cheatsheet;
mod devhooks;
mod files;
mod gallery;
mod icons;
mod instance;
mod jobs;
mod notes;
mod overview;
mod part;
mod picker;
mod review;
mod scribe;
mod settings;
mod terminal;
mod themes;
mod tips;
mod todo;

use gpui::{
    App, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions, actions, prelude::*, px,
    size,
};
use loom_core::api::{remote::Remote, socket};
use loom_core::window::conn;

actions!(loom, [Quit]);

/// The app id when `LOOM_APP_ID` is unset: the same loom (and loomd) as the GTK window's.
const APP_ID: &str = "dev.shirvani.Loom";

fn main() {
    // LOOM_APP_ID: a separate instance (tests), with its own loomd, agents and settings.
    let app_id = std::env::var("LOOM_APP_ID").unwrap_or_else(|_| APP_ID.to_owned());
    // --gallery (debug builds): loom-ui's widgets, with no loomd.
    let gallery = cfg!(debug_assertions) && std::env::args().any(|a| a == "--gallery");
    // A window already runs for this app id: it gets the folders to open and comes forward.
    let window_socket = instance::socket_path(&app_id);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cwd = std::env::current_dir().unwrap_or_default();
    let folders: Vec<String> = instance::folders(&args, &cwd).iter().map(|p| p.to_string_lossy().into_owned()).collect();
    if !gallery && instance::hand_over(&window_socket, &folders) {
        eprintln!("loom: handed over to the window already running");
        return;
    }
    gpui_platform::application().with_assets(icons::Assets).run(move |cx: &mut App| {
        // Less motion when the desktop asks for it (GNOME's enable-animations): loom's small motions stop.
        loom_ui::motion::follow_desktop(cx);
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
        // loom's Claude folder for this app id (Settings → Claude): a test instance keeps its own.
        loom_core::plugin::init(&app_id);

        loom_ui::fonts::load(cx);
        let settings = loom_core::settings::get();
        // "System" from the desktop's scheme from the first frame (the window follows it after).
        cx.set_global(themes::SystemDark(matches!(cx.window_appearance(), gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark)));
        cx.set_global(themes::theme(&settings.theme, themes::is_dark(&settings.theme_mode, cx)));

        // libnevis's keys first (its text box's): of two bindings matching as deep, the later
        // wins, so loom's "Picker > Input", "Find > Input" and "Completing > Input" keys
        // (Enter takes the item, not a submit) must come after.
        editor::bind_keys(cx);
        loom_ui::bind_keys(cx);
        chat::bind_keys(cx);
        agents::bind_keys(cx);
        gallery::bind_keys(cx);
        jobs::bind_keys(cx);
        picker::bind_keys(cx);
        cheatsheet::bind_keys(cx);
        settings::bind_keys(cx);
        board::bind_keys(cx);
        notes::bind_keys(cx);
        files::bind_keys(cx);
        review::bind_keys(cx);
        terminal::bind_keys(cx);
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
            match cx.open_window(options, |window, cx| cx.new(|cx| gallery::Gallery::new(window, cx))) {
                Ok(window) => devhooks::start(window.into(), cx),
                Err(err) => {
                    eprintln!("loom: no window: {err}");
                    cx.quit();
                }
            }
            return;
        }
        match cx.open_window(options, |window, cx| cx.new(|cx| agents::Agents::new(window, cx))) {
            Ok(window) => {
                devhooks::start(window.into(), cx);
                follow_launches(window, &window_socket, folders, cx);
            }
            Err(err) => {
                eprintln!("loom: no window: {err}");
                cx.quit();
            }
        }
    });
}

/// Opens this launch's `folders`, then each later launch's, bringing the window forward.
fn follow_launches(window: gpui::WindowHandle<agents::Agents>, socket: &std::path::Path, folders: Vec<String>, cx: &mut App) {
    let launches = match instance::listen(socket) {
        Ok(launches) => {
            // The socket goes with the window (a later launch would replace it, but tidier).
            let socket = socket.to_owned();
            cx.on_app_quit(move |_| {
                let _ = std::fs::remove_file(&socket);
                async {}
            })
            .detach();
            Some(launches)
        }
        Err(err) => {
            eprintln!("loom: a second launch can't reach this window: {err}");
            None
        }
    };
    cx.spawn(async move |cx| {
        let mut next = Some(folders);
        while let Some(folders) = next.take() {
            let _ = window.update(cx, |agents, window, cx| {
                window.activate_window();
                for folder in &folders {
                    agents.open_folder(std::path::Path::new(folder), window, cx);
                }
            });
            next = match &launches {
                Some(launches) => launches.recv().await.ok(),
                None => None,
            };
        }
    })
    .detach();
}
