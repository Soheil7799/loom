//! loomd from the window: settings applied, its state on the strip, a restart, and away mode.

use super::*;

impl Agents {
    /// loomd's settings, as last said (empty before the feed syncs).
    pub(super) fn settings(&self) -> Value {
        self.feeds.settings.as_ref().and_then(|f| f.items().first().cloned()).unwrap_or_default()
    }

    /// The theme and the text zoom follow the settings, whoever changed them.
    pub(super) fn apply_settings(&mut self, cx: &mut Context<Self>) {
        let s = self.settings();
        if s.is_null() {
            return;
        }
        // This process's own copy (speech to text and Scribe read it).
        let before = loom_core::settings::get();
        let now = loom_core::settings::from_item(&s, &before);
        // The composer's "Working" line names Esc only without the hint bar (cached chats redrawn).
        let hints_changed = (now.hint_bar, now.calm) != (before.hint_bar, before.calm);
        loom_core::settings::adopt(now);
        if hints_changed {
            cx.refresh_windows();
        }
        let terminal_font = s["terminal_font"].as_str().unwrap_or(loom_core::settings::TERMINAL_FONT);
        if cx.try_global::<crate::terminal::TerminalFont>().is_none_or(|f| f.0 != terminal_font) {
            cx.set_global(crate::terminal::TerminalFont(terminal_font.to_owned()));
            cx.refresh_windows();
        }
        let theme = crate::themes::theme(s["theme"].as_str().unwrap_or("nocturne"), crate::themes::is_dark(s["theme_mode"].as_str().unwrap_or(""), cx));
        let scale = s["text_scale"].as_f64().unwrap_or(1.0) as f32;
        let old = cx.try_global::<TextScale>().map_or(1.0, |t| t.0);
        // Each only when it changed: the theme's observers colour every chat and file again
        // (Ctrl+= changes the scale alone).
        let recoloured = theme != Theme::of(cx);
        if recoloured {
            cx.set_global(theme);
        }
        if scale != old {
            cx.set_global(TextScale(scale));
        }
        if recoloured || scale != old {
            cx.refresh_windows();
        }
    }

    /// What loomd is to this window: connected as the same version, older or newer (its
    /// version, or commands this window uses that it lacks), refusing it, or not reachable.
    pub(super) fn loomd_state(&self) -> (&'static str, String, String) {
        conn::loomd_state(env!("CARGO_PKG_VERSION")).unwrap_or_else(|| ("suspended", "Starting…".to_owned(), "Starting loom's background service…".to_owned()))
    }

    pub(crate) fn app_id() -> String {
        std::env::var("LOOM_APP_ID").unwrap_or_else(|_| crate::APP_ID.to_owned())
    }

    /// The footer clicked: an older or newer loomd restarted as this window's version (after
    /// asking: its working agents stop), a newer loom installed restarted into, a refusing one
    /// explained, a gone one started again; with `older_build` (Home's notice), one of this
    /// version but an older build restarted, after asking too.
    pub(super) fn loomd_clicked(&mut self, older_build: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.restarting {
            return;
        }
        let (state, _, tip) = self.loomd_state();
        let socket = loom_core::api::socket::socket_path(&Self::app_id());
        let busy: Vec<String> = self.agents().iter().filter(|a| a.status == Status::Working).map(|a| a.title.clone()).collect();
        let stops = if busy.is_empty() { String::new() } else { format!(" Working now, they stop (their conversations are kept and go on): {}.", busy.join(", ")) };
        let this = cx.entity().downgrade();
        let dialog = match state {
            // Not reachable: asked off the window's thread (a hung socket waits seconds); none
            // answers, so one is started (nothing runs to stop).
            "suspended" => {
                let gone = cx.background_executor().spawn(async move { loom_core::api::socket::running(&socket).is_none() });
                cx.spawn(async move |this, cx| {
                    if gone.await {
                        this.update(cx, |a, cx| a.restart_loomd(cx)).ok();
                    }
                })
                .detach();
                return;
            }
            "blocked" if conn::update_installed() => cx.new(|cx| {
                // shortcut: restarts now only; add "when quiet" (once no agent works) if asked for.
                loom_ui::dialog::Dialog::new("Restart into the new loom?", format!("This window and loom's background service stop and the new ones start; conversations are kept.{stops}"), cx)
                    .destructive()
                    .button("Later", |_, _| {}, cx)
                    .button("Restart now", move |_, cx| relaunch(cx), cx)
            }),
            "blocked" => cx.new(|cx| {
                // (the footer's tooltip says "Click to restart"; here the button is beside it)
                let tip = tip.replace("Click to restart it", "Restarting starts it");
                loom_ui::dialog::Dialog::new("Restart loom's background service?", format!("{tip}{stops}"), cx).destructive().button("Cancel", |_, _| {}, cx).button("Restart", move |_, cx| {
                    this.update(cx, |a, cx| a.restart_loomd(cx)).ok();
                }, cx)
            }),
            "failed" => cx.new(|cx| loom_ui::dialog::Dialog::new("loom's background service refuses this window", tip, cx).button("Close", |_, _| {}, cx)),
            "done" if older_build => cx.new(|cx| {
                let tip = "It runs an older build than the one installed. Restarting starts the installed one.";
                loom_ui::dialog::Dialog::new("Restart loom's background service?", format!("{tip}{stops}"), cx).destructive().button("Cancel", |_, _| {}, cx).button("Restart", move |_, cx| {
                    this.update(cx, |a, cx| a.restart_loomd(cx)).ok();
                }, cx)
            }),
            _ => return,
        };
        self.show_dialog(dialog, window, cx);
    }

    /// loomd stopped, then started again as this window's version; the connection follows.
    pub fn restart_loomd(&mut self, cx: &mut Context<Self>) {
        self.restarting = true;
        self.loomd_sign = ("suspended", "Starting…".to_owned(), "Starting loom's background service as this window's version…".to_owned());
        cx.notify();
        crate::chat::keep_drafts();
        // Asked to stop; one older than loomd_stop is sent SIGTERM (as `systemctl stop` would).
        let hello = conn::loomd().map(|r| r.hello()).unwrap_or_default();
        let asked = hello["capabilities"]["commands"].as_array().is_some_and(|c| c.iter().any(|c| c == "loomd_stop"));
        if asked {
            conn::command("loom window", "loomd_stop", json!({}));
        }
        let app_id = Self::app_id();
        let socket = loom_core::api::socket::socket_path(&app_id);
        let work = cx.background_executor().spawn(async move { conn::restart_loomd(&socket, &app_id, asked) });
        cx.spawn(async move |this, cx| {
            let started = work.await;
            this.update(cx, |a, cx| {
                a.restarting = false;
                a.loomd_sign = match started {
                    Ok(()) => a.loomd_state(),
                    Err(err) => ("failed", "Background service: failed".to_owned(), err),
                };
                // Home's "older build" notice looked at again with the new loomd.
                if let Some(overview) = a.overview.clone() {
                    overview.update(cx, |o, cx| o.check_loomd(cx));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Away mode: for how long (or ended). While on, Claude's own questions are answered
    /// "decide yourself, note it on the board"; permissions still wait.
    pub(super) fn choose_away(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = loom_core::state::now();
        let mut choices: Vec<(u64, String)> = vec![(now + 3600, "For 1 hour".into()), (now + 3 * 3600, "For 3 hours".into())];
        for hour in [7, 9] {
            if let Some(at) = loom_core::settings::next_clock(hour) {
                choices.push((at, format!("Until {hour}:00")));
            }
        }
        if self.settings()["away_until"].as_u64().unwrap_or(0) > now {
            choices.insert(0, (0, "I'm back: end away mode".into()));
        }
        let items = choices.into_iter().map(|(until, label)| (until.to_string(), label)).collect();
        let picker = cx.new(|cx| Picker::new("Away: agents decide their own questions (permissions still wait). Until…", items, window, cx));
        cx.subscribe_in(&picker, window, |a, _, Picked(until): &Picked, window, cx| {
            a.close_overlay(window, cx);
            if let Ok(until) = until.parse::<u64>() {
                conn::command("loom window", "set_settings", json!({ "changes": { "away_until": until } }));
            }
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }

    /// Notices held: for how long (or let through again). While held, no desktop notice or
    /// pill pops (the inbox still fills); when it ends, loomd says what came in one notice.
    pub(super) fn choose_hold(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = loom_core::state::now();
        let mut choices: Vec<(u64, String)> = vec![(now + 30 * 60, "For 30 minutes".into()), (now + 3600, "For 1 hour".into()), (now + 2 * 3600, "For 2 hours".into())];
        if let Some(at) = loom_core::settings::next_clock(9) {
            choices.push((at, "Until 9:00".into()));
        }
        if self.settings()["notices_held_until"].as_u64().unwrap_or(0) > now {
            choices.insert(0, (0, "Let notices through again".into()));
        }
        let items = choices.into_iter().map(|(until, label)| (until.to_string(), label)).collect();
        let picker = cx.new(|cx| Picker::new("Hold notices: nothing pops, then one summary. Until…", items, window, cx));
        cx.subscribe_in(&picker, window, |a, _, Picked(until): &Picked, window, cx| {
            a.close_overlay(window, cx);
            if let Ok(until) = until.parse::<u64>() {
                conn::command("loom window", "set_settings", json!({ "changes": { "notices_held_until": until } }));
            }
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }
}
