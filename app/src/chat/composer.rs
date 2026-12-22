//! The composer: the message box, its controls and completions, what is dropped or pasted on
//! it, and the keys that act from it.

use super::*;
use super::links::pasted_files;
use super::mentions::{card_mentions, mention_kind, note_mentions, todo_mentions};

impl Chat {
    /// `text` added to the message box after what is typed there (a draft is never lost),
    /// focused, the caret at its end.
    pub fn add_to_composer(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.composer.as_ref().map(|c| c.read(cx).text().trim_end().to_owned()).unwrap_or_default();
        let text = if typed.is_empty() { text.to_owned() } else { format!("{typed}\n\n{text}") };
        self.put_in_composer(&text, window, cx);
    }

    /// `text` put in the message box (replacing what is there), focused, the caret at its end.
    pub fn put_in_composer(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(composer) = &self.composer {
            composer.update(cx, |c, cx| c.set_text(text, cx));
            composer.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    /// Esc: the agent's turn stopped (while one is under way).
    pub(super) fn stop(&mut self, _: &Stop, _: &mut Window, cx: &mut Context<Self>) {
        match (self.agent, self.mine(&self.agents)) {
            (Some(agent), Some(me)) if me["busy"].as_bool().unwrap_or(false) => {
                self.stop_turn(agent, cx);
            }
            _ => cx.propagate(),
        }
    }

    /// Its turn told to stop, the status line saying so at once.
    fn stop_turn(&mut self, agent: u32, cx: &mut Context<Self>) {
        self.stopping = Some(std::time::Instant::now());
        cx.notify();
        let (refused, back) = async_channel::bounded::<()>(1);
        conn::command_then("loom window", "stop", json!({ "agent": agent.to_string() }), move |result| {
            if result.is_none() {
                let _ = refused.try_send(());
            }
        });
        cx.spawn(async move |this, cx| {
            if back.recv().await.is_ok() {
                this.update(cx, |chat, cx| {
                    chat.stopping = None;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Ctrl+Enter: what is typed goes too, and the queue goes into the running turn now.
    pub(super) fn send_now(&mut self, _: &SendNow, _: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = self.agent else { return };
        if let Some(composer) = &self.composer {
            composer.update(cx, |c, cx| c.submit(cx));
        }
        conn::command("loom window", "send_now", json!({ "agent": agent.to_string() }));
    }

    /// Shift+Tab: the agent's next permission mode.
    pub(super) fn next_mode(&mut self, _: &NextMode, window: &mut Window, cx: &mut Context<Self>) {
        // Only from the message box: elsewhere Shift+Tab goes back a field (a question's options).
        if !self.composer_focused(window, cx) {
            return cx.propagate();
        }
        let (Some(agent), Some(me)) = (self.agent, self.mine(&self.agents)) else { return cx.propagate() };
        // Bypass is never one key press away (its own pick in the mode menu).
        let modes: Vec<&str> = me["modes"].as_array().into_iter().flatten().filter_map(|m| m.as_str().or(m["id"].as_str())).filter(|m| *m != "bypassPermissions").collect();
        let now = me["mode"].as_str().unwrap_or_default();
        let at = modes.iter().position(|m| *m == now).map_or(0, |i| i + 1);
        if let Some(next) = modes.get(at % modes.len().max(1)) {
            conn::command("loom window", "set_mode", json!({ "agent": agent.to_string(), "mode": next }));
        }
    }

    /// Whether the composer has the keyboard focus.
    pub(super) fn composer_focused(&self, window: &Window, cx: &App) -> bool {
        self.composer.as_ref().is_some_and(|c| c.read(cx).is_focused(window))
    }

    /// Tab in an empty composer: the agent's suggested next message (otherwise Tab moves on).
    pub(super) fn take_suggestion(&mut self, _: &TakeSuggestion, window: &mut Window, cx: &mut Context<Self>) {
        if !self.composer_focused(window, cx) {
            return cx.propagate();
        }
        let suggestion = self.mine(&self.inputs).and_then(|i| i["suggestion"].as_str().filter(|s| !s.is_empty()).map(str::to_owned));
        match (suggestion, &self.composer) {
            (Some(text), Some(composer)) if composer.read(cx).text().is_empty() => composer.update(cx, |c, cx| c.set_text(&text, cx)),
            _ => cx.propagate(),
        }
    }

    /// ↑ (`older`) or ↓ on the composer's edge: through the messages sent; past the newest,
    /// what was being typed.
    pub(super) fn recall(&mut self, older: bool, cx: &mut Context<Self>) {
        let Some(composer) = self.composer.clone() else { return cx.propagate() };
        // (not another agent's message, nor one starting with `!`: never the user's, who would
        // run it as theirs)
        let history: Vec<String> = self.sources.iter().filter(|s| s.kind == "user" && loom_core::aware::told(&s.text).is_none() && loom_core::agent::shell_command(&s.text).is_none()).map(|s| s.text.clone()).collect();
        if history.is_empty() {
            return;
        }
        let next = match (self.history_at, older) {
            (None, true) => {
                self.history_draft = composer.read(cx).text().to_string();
                Some(history.len() - 1)
            }
            (None, false) => return,
            (Some(0), true) => Some(0),
            (Some(i), true) => Some(i - 1),
            (Some(i), false) if i + 1 < history.len() => Some(i + 1),
            (Some(_), false) => None,
        };
        self.history_at = next;
        let text = next.map_or_else(|| self.history_draft.clone(), |i| history[i].clone());
        // Going back, the caret at the start (↑ again goes on back); forward, at the end.
        composer.update(cx, |c, cx| {
            c.set_text(&text, cx);
            if older {
                c.select(0..0, cx);
            }
        });
    }

    /// A session setting's values (`options`, flattened from groups): (value, name).
    pub(super) fn option_values(option: &Value) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for entry in option["options"].as_array().into_iter().flatten() {
            if entry["options"].is_array() {
                out.extend(Self::option_values(entry));
            } else if let Some(value) = entry["value"].as_str() {
                out.push((value.to_owned(), entry["name"].as_str().unwrap_or(value).to_owned()));
            }
        }
        out
    }

    /// The menu of setting `option`'s values, at `at`; the one picked is set (`set_option`).
    pub(super) fn open_option_menu(&mut self, option: Value, at: gpui::Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = self.agent else { return };
        let id = option["id"].as_str().unwrap_or_default().to_owned();
        let name = option["name"].as_str().unwrap_or(&id).to_owned();
        let menu = cx.new(|cx| {
            Self::option_values(&option).into_iter().fold(loom_ui::menu::Menu::new(name, window, cx), |menu, (value, label)| {
                let id = id.clone();
                menu.item(label, move |_, _| {
                    conn::command("loom window", "set_option", json!({ "agent": agent.to_string(), "option": id, "value": value }));
                })
            })
        });
        loom_ui::menu::show(self, |v| &mut v.option_menu, menu, at, window, cx, |v, window, cx| {
            v.focus(window, cx);
        });
    }

    /// The menu of the agent's permission modes, at `at` (the mode chip's), the current one
    /// marked; the one picked is set. Bypass is in it, in the error colour.
    pub(super) fn open_mode_menu(&mut self, at: gpui::Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = self.agent else { return };
        let (modes, now, ..) = self.palette_facts();
        let menu = cx.new(|cx| {
            modes.into_iter().fold(loom_ui::menu::Menu::new("Permissions", window, cx), |menu, (id, name)| {
                let name = if name == id { crate::agents::palette::mode_name(&id) } else { name };
                let menu = menu.item(name, {
                    let id = id.clone();
                    move |_, _| conn::command("loom window", "set_mode", json!({ "agent": agent.to_string(), "mode": id }))
                });
                let menu = menu.chosen(id == now);
                let menu = match crate::settings::MODES.iter().find(|(mode, ..)| *mode == id) {
                    Some((_, _, what)) => menu.detail(*what),
                    None => menu,
                };
                if id == "bypassPermissions" { menu.danger() } else { menu }
            })
        });
        loom_ui::menu::show(self, |v| &mut v.option_menu, menu, at, window, cx, |v, window, cx| {
            v.focus(window, cx);
        });
    }

    /// The key bound to `action` in the chat, as people read it (`fallback` before the chat is
    /// first drawn), so the line above the composer and Send's tip say the key that works.
    pub(super) fn key_of(&self, action: &dyn gpui::Action, fallback: &str, window: &Window) -> String {
        loom_ui::kbd::binding_in(action, &self.focus_handle, window).unwrap_or_else(|| fallback.to_owned())
    }

    /// The agent's status line now (loom_core::window::status), with Keep waiting's choice.
    pub(super) fn status_line(&self) -> Option<loom_core::window::status::Line> {
        let me = self.mine(&self.agents)?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        loom_core::window::status::line_now(&me, now)
    }

    /// The messages queued for when the turn ends, as they were sent.
    pub(super) fn queued(&self) -> Vec<String> {
        self.mine(&self.inputs).and_then(|i| i["queued"].as_array().cloned()).unwrap_or_default().iter().map(|q| q.as_str().or(q["text"].as_str()).unwrap_or_default().to_owned()).collect()
    }

    /// Queued message `text`, the one at `index` as drawn, taken back into the message box.
    fn unqueue(&mut self, index: usize, text: &str) {
        let Some(agent) = self.agent else { return };
        // (a double click takes one)
        if !self.strips_settled() || self.pressed_lately("unqueue", crate::pill::SETTLE) {
            return;
        }
        conn::command_result("loom window", "unqueue", json!({ "agent": agent.to_string(), "index": index, "text": text }), |result| match result {
            Err(loom_core::api::Error::Conflict(_)) => conn::tell("That message was sent already"),
            Err(err) => conn::tell_error(&format!("That didn't work: {err}")),
            Ok(_) => {}
        });
    }

    /// The messages queued for when the turn ends, each with × to take it back.
    pub(super) fn queue_strip(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let queued = self.queued();
        if queued.is_empty() {
            return None;
        }
        let this = cx.entity().downgrade();
        Some(
            div().w_full().flex().justify_center().px(px(CHAT_PADDING[1])).pb(px(6.)).child(
                div()
                    .id("queue")
                    .role(A11yRole::List)
                    .aria_label(format!("Queued, {}", queued.len()))
                    .w_full()
                    .max_w(px(COLUMN_MAX))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .children(queued.into_iter().enumerate().map(|(i, sent)| {
                        let text = match loom_core::aware::told(&sent) {
                            Some((from, said)) => format!("{}: {said}", loom_core::aware::told_label(from)),
                            None => sent.clone(),
                        };
                        let this = this.clone();
                        div()
                            .id(("queued", i))
                            .role(A11yRole::ListItem)
                            .aria_label(format!("Queued: {text}"))
                            .flex()
                            .gap(px(8.))
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .bg(theme.pane)
                            .child(div().text_color(theme.quiet).child("Queued"))
                            .child(div().flex_1().truncate().child(text))
                            .child(
                                // A 24 px target, its outer 4 px over the row's padding (the
                                // row keeps its height).
                                loom_ui::focus::ring(div(), theme)
                                    .id(("unqueue", i))
                                    .role(A11yRole::Button)
                                    .aria_label("Take it back")
                                    .tab_index(0)
                                    .size(px(24.))
                                    .my(px(-4.))
                                    .mr(px(-6.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(loom_ui::scale::RADIUS_XS))
                                    .cursor_pointer()
                                    .text_color(theme.quiet)
                                    .hover(|s| s.bg(theme.hover()).text_color(theme.fg))
                                    .on_click(move |_, _, cx| {
                                        this.update(cx, |c, _| c.unqueue(i, &sent)).ok();
                                    })
                                    .child(crate::icons::icon(crate::icons::CLOSE, theme.quiet, 12.)),
                            )
                    })),
            ),
        )
    }

    /// Above the composer, the status line: what the agent does, how long, a stall (Stop, Keep waiting), its
    /// subagents' strip shown or not.
    pub(super) fn input_bar(&self, theme: &Theme, window: &Window, line: Option<&loom_core::window::status::Line>, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let agent = self.agent?;
        let me = self.mine(&self.agents);
        let busy = me.as_ref().is_some_and(|m| m["busy"].as_bool().unwrap_or(false));
        // The hint bar says the keys already: then only the state.
        // (calm mode hides the hint bar: the keys are said here then)
        let settings = loom_core::settings::get();
        // Asking: the turn waits on a question, not on the model.
        let asking = me.as_ref().is_some_and(|m| m["status"] == "blocked" || m["questions"].as_u64().unwrap_or(0) > 0);
        // (5 s: a turn that goes on after all is not said to be stopping for good)
        let stopping = self.stopping.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(5));
        let said = match line {
            _ if stopping => "Stopping…".to_owned(),
            Some(l) => l.text.clone(),
            None if asking => "Waiting for your answer".to_owned(),
            None => "Working…".to_owned(),
        };
        let keys = (!asking && !(settings.hint_bar && !settings.calm)).then(|| format!("{} stops · {} sends now", self.key_of(&Stop, "Esc", window), self.key_of(&SendNow, "Ctrl+Enter", window)));
        let stalled = line.is_some_and(|l| l.stalled);
        // The strip's toggle, while it has subagents to show.
        let crew = self.crew.as_ref().is_some_and(|c| c.items().iter().any(|c| c["ended"].is_null()));
        let stall_key = line.and_then(|l| l.stall_key.clone());
        // What a screen reader hears: the line's words when worth saying, else what it heard last.
        if let Some(l) = line.filter(|l| l.announce) {
            *self.said_aloud.borrow_mut() = l.spoken.clone().into();
        }
        let spoken = line.map(|_| self.said_aloud.borrow().clone()).filter(|s| !s.is_empty());
        let this = cx.entity().downgrade();
        let crew_hidden = self.crew_hidden;
        // One line, however narrow the chat (a second one would lift the message box): what is
        // said gives way first, then the keys.
        let working = div()
            .flex()
            .flex_1()
            .gap(px(8.))
            .items_center()
            .min_w_0()
            .child(div().min_w_0().truncate().when(stalled, |d| d.text_color(theme.wait)).child(said))
            // The phase's time in figures of one width, in a box of its own: the line beside it
            // doesn't shift as it ticks.
            .children(line.and_then(|l| l.elapsed.clone()).map(|t| div().flex_shrink_0().min_w(px(40.)).font(loom_ui::fonts::digits(gpui::FontWeight::NORMAL)).child(t)))
            // Its subagents: the strip, folded or not.
            .when(crew && !stalled, |d| {
                let this = this.clone();
                d.child(loom_ui::button::small("crew-toggle", if crew_hidden { "Show" } else { "Hide" }, theme, move |_, cx| {
                    this.update(cx, |c, cx| {
                        c.crew_hidden = !c.crew_hidden;
                        cx.notify();
                    })
                    .ok();
                })
                .flex()
                .items_center()
                .gap(px(4.))
                .child(crate::icons::icon(if crew_hidden { crate::icons::CHEVRON_RIGHT } else { crate::icons::CHEVRON_DOWN }, theme.quiet, 12.))
                .aria_label(if crew_hidden { "Show the subagents" } else { "Hide the subagents" }))
            })
            .when(stalled, |d| {
                let key = stall_key.clone().unwrap_or_default();
                let stop_this = this.clone();
                d.child(loom_ui::button::small("stall-stop", "Stop", theme, move |_, cx| {
                    stop_this.update(cx, |c, cx| c.stop_turn(agent, cx)).ok();
                }).aria_label("Stop the turn"))
                .child(loom_ui::button::small("stall-keep", "Keep waiting", theme, move |window, _| {
                    loom_core::window::status::keep_waiting(&agent.to_string(), &key);
                    // (the whole window: the sidebar says the stall too)
                    window.refresh();
                }).aria_label("Keep waiting"))
            })
            .children(keys.filter(|_| !stalled).map(|k| div().min_w_0().truncate().child(k)))
            // The phase for a screen reader, said as it changes (no seconds: once per change).
            .children(spoken.map(|spoken| {
                div()
                    .id("status-line")
                    .role(A11yRole::Status)
                    .aria_label(spoken)
                    .a11y_synthetic_children(|b| b.parent_node().set_live(gpui::accesskit::Live::Polite))
                    .absolute()
                    .size_0()
                    .overflow_hidden()
            }));
        Some(
            div().w_full().flex().justify_center().px(px(CHAT_PADDING[1])).pb(px(6.)).child(
                div()
                    .w_full()
                    .max_w(px(COLUMN_MAX))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .items_center()
                            .relative()
                            .text_color(theme.quiet)
                            .when(busy || line.is_some(), |d| d.child(working)),
                    ),
            ),
        )
    }

    /// The composer's own controls: the permission mode (a click: the
    /// next one), the session's settings (each a menu of its values), and Send.
    pub(super) fn composer_controls(&self, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let me = self.mine(&self.agents);
        let mode = me.as_ref().and_then(|m| m["mode"].as_str().map(str::to_owned));
        let busy = me.as_ref().is_some_and(|m| m["busy"].as_bool().unwrap_or(false));
        // Claude Code's fast mode is left out: a niche switch that read as noise in the row.
        let options: Vec<Value> = me.as_ref().and_then(|m| m["options"].as_array().cloned()).unwrap_or_default().into_iter().filter(|o| o["id"] != "mode" && !o["name"].as_str().unwrap_or_default().starts_with("Fast") && !Self::option_values(o).is_empty()).collect();
        let this = cx.entity().downgrade();
        // Each control shows its value only (its name in its tooltip and spoken label); the
        // permission mode a shield before it, in `mode`'s colour (filled: it runs things without
        // asking). One row, however narrow the chat.
        let pill = |id: gpui::ElementId, name: String, value: String, mode: Option<(gpui::Hsla, bool)>| {
            loom_ui::focus::ring(div(), theme)
                .id(id)
                .role(A11yRole::Button)
                .map(|d| crate::tips::tip_label(d, format!("{name}: {value}"), None))
                .tab_index(0)
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(6.))
                .py(px(2.))
                .rounded(px(6.))
                .text_size(px(13.))
                .cursor_pointer()
                .when_some(mode, |d, (colour, filled)| d.when(filled, |d| d.bg(colour.opacity(0.16))).child(crate::icons::icon(crate::icons::SHIELD, colour, 14.)))
                .hover(|d| d.bg(theme.hover()))
                .child(div().min_w_0().truncate().font_weight(gpui::FontWeight::MEDIUM).text_color(mode.map_or(theme.fg, |(colour, _)| colour)).child(value))
                .child(crate::icons::icon(crate::icons::CHEVRON_DOWN, theme.quiet, 12.))
        };
        let send_this = this.clone();
        let send_focus = self.send_focus.clone();
        let stop_key = self.key_of(&Stop, "Esc", window);
        let empty = self.composer.as_ref().is_none_or(|i| i.read(cx).text().is_empty());
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .pb(px(8.))
            .child(div().flex_1().min_w_0().flex().items_center().gap(px(4.)).overflow_hidden().children(mode.map(|mode| {
                let this = this.clone();
                // Coloured by risk: asking modes quiet, the ones that act alone in the accent,
                // running everything unasked in the error colour.
                let colour = match mode.as_str() {
                    "acceptEdits" | "auto" => (theme.accent, true),
                    "bypassPermissions" => (theme.err, true),
                    _ => (theme.quiet, false),
                };
                // A menu, as its chevron says (Shift+Tab in the message box still steps through).
                let placed = Rc::new(std::cell::Cell::new(gpui::Bounds::default()));
                let at = placed.clone();
                pill("mode".into(), "Permissions".into(), crate::agents::palette::mode_name(&mode), Some(colour))
                    .on_click(move |_, window, cx| {
                        this.update(cx, |c, cx| c.open_mode_menu(at.get(), window, cx)).ok();
                    })
                    .child(gpui::canvas(move |b, _, _| placed.set(b), |_, _, _, _| {}).absolute().inset_0())
            }))
            .children(options.into_iter().enumerate().map(|(i, option)| {
                let current = option["currentValue"].as_str().unwrap_or_default().to_owned();
                let shown = Self::option_values(&option).into_iter().find(|(v, _)| *v == current).map_or(current, |(_, n)| n);
                // "Default (recommended)" reads long in a row of controls: its first word.
                let shown = shown.split(" (").next().unwrap_or_default().to_owned();
                let name = option["name"].as_str().unwrap_or_default().trim_end_matches(" mode").to_owned();
                let this = this.clone();
                // Where it is drawn, for its menu to drop from it (above, with no room below).
                let placed = Rc::new(std::cell::Cell::new(gpui::Bounds::default()));
                let at = placed.clone();
                pill(("option", i).into(), name, shown, None)
                    .on_click(move |_, window, cx| {
                        let option = option.clone();
                        this.update(cx, |c, cx| c.open_option_menu(option, at.get(), window, cx)).ok();
                    })
                    .child(gpui::canvas(move |b, _, _| placed.set(b), |_, _, _, _| {}).absolute().inset_0())
            })))
            .child(self.attach_button(theme, cx))
            .children(self.mic_button(theme, cx))
            .child(
                loom_ui::focus::ring(div(), theme)
                    .id("send")
                    .role(A11yRole::Button)
                    .tab_index(0)
                    .size(px(32.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(if busy || empty { theme.fg.opacity(0.08) } else { theme.accent })
                    .when(!empty || busy, |d| d.cursor_pointer())
                    .when(empty && !busy, |d| d.aria_description("nothing to send yet"))
                    .when(!empty && !busy, |d| d.hover(|d| d.bg(Theme::filled_hover(theme.accent, theme.on_accent))).active(|d| d.bg(theme.accent.opacity(0.7))))
                    .when(busy, |d| d.hover(|d| d.bg(theme.fg.opacity(0.14))).active(|d| d.bg(theme.fg.opacity(0.2))))
                    .map(|d| if busy { crate::tips::tip_focus_label(d, &send_focus, "Stop the turn", Some(&stop_key)) } else { crate::tips::tip_focus_label(d, &send_focus, "Send", Some("Enter")) })
                    .on_click(move |_, window, cx| {
                        send_this
                            .update(cx, |c, cx| {
                                if busy {
                                    c.stop(&Stop, window, cx)
                                } else if let Some(composer) = c.composer.clone() {
                                    composer.update(cx, |input, cx| input.submit(cx));
                                }
                            })
                            .ok();
                    })
                    .child(if busy {
                        crate::icons::icon(crate::icons::MARK_SQUARE, theme.fg, 10.).into_any_element()
                    } else {
                        crate::icons::icon(crate::icons::UP, if empty { theme.quiet } else { theme.on_accent }, 16.).into_any_element()
                    }),
            )
    }

    /// What the composer's word at the caret could become: `/` at the start, the agent's
    /// commands; after `@`, the project's files (asked of loomd), or its board's cards, the
    /// notes or other agents' todos (`@card`, `@note`, `@todo`).
    pub(super) fn complete(&mut self, composer: &Entity<Input>, cx: &mut Context<Self>) {
        let (text, caret) = {
            let c = composer.read(cx);
            (c.text().to_string(), c.selection().end.min(c.text().len()))
        };
        if (text.as_str(), caret) == (self.completed_at.0.as_str(), self.completed_at.1) {
            return;
        }
        self.completed_at = (text.clone(), caret);
        let before = &text[..caret];
        let word_start = before.rfind(char::is_whitespace).map_or(0, |i| i + before[i..].chars().next().map_or(1, char::len_utf8));
        let word = &before[word_start..];
        if word_start == 0 && word.starts_with('/') && !word.is_empty() {
            let commands: Vec<(String, String)> = self
                .mine(&self.inputs)
                .and_then(|i| i["commands"].as_array().cloned())
                .unwrap_or_default()
                .iter()
                .filter_map(|c| Some((format!("/{}", c["name"].as_str()?), c["about"].as_str().unwrap_or_default().to_owned())))
                .filter(|(name, _)| name.starts_with(word))
                .take(8)
                .collect();
            return self.offer(word_start..caret, commands, cx);
        }
        if let Some(query) = word.strip_prefix('@') {
            let Some(me) = self.mine(&self.agents) else { return };
            let project = me["project_id"].as_str().unwrap_or_default().to_owned();
            let (range, word) = (word_start..caret, word.to_owned());
            let (done, answer) = async_channel::bounded::<Vec<(String, String)>>(1);
            match mention_kind(query) {
                Some(("card", filter)) => {
                    let filter = filter.to_owned();
                    conn::command_then("loom window", "board", json!({ "project": project }), move |result| {
                        let _ = done.try_send(result.map(|board| card_mentions(&board, &filter)).unwrap_or_default());
                    });
                }
                Some(("note", filter)) => {
                    // Only with Notes on (and a vault): the vault walked off the UI thread.
                    let Some(vault) = loom_core::vault::current() else { return };
                    let filter = filter.to_owned();
                    cx.background_spawn(async move {
                        let _ = done.try_send(note_mentions(&loom_core::vault::all_notes(&vault), &filter));
                    })
                    .detach();
                }
                Some((_, filter)) => {
                    let agents = self.agents.as_ref().map(|f| f.items().clone()).unwrap_or_default();
                    let _ = done.try_send(todo_mentions(&agents, &me, filter));
                }
                None => {
                    let query = query.to_owned();
                    conn::command_then("loom window", "files_find", json!({ "project": project, "query": query, "limit": 8 }), move |result| {
                        let files = result.and_then(|r| r["files"].as_array().cloned()).unwrap_or_default().iter().filter_map(|f| f.as_str().map(|f| (format!("@{f}"), String::new()))).collect();
                        let _ = done.try_send(files);
                    });
                }
            }
            let this = cx.entity().downgrade();
            self.completing = Some(cx.spawn(async move |_, cx| {
                if let Ok(items) = answer.recv().await {
                    this.update(cx, |chat, cx| {
                        // Still the word it was asked for (an answer can come after more typing).
                        let still = chat.composer.as_ref().is_some_and(|c| c.read(cx).text().get(range.clone()) == Some(word.as_str()));
                        if still {
                            chat.offer(range, items, cx);
                        }
                    })
                    .ok();
                }
            }));
            return;
        }
        if self.completion.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn offer(&mut self, range: std::ops::Range<usize>, items: Vec<(String, String)>, cx: &mut Context<Self>) {
        self.completion = (!items.is_empty()).then_some(Completion { range, items, chosen: 0 });
        cx.notify();
    }

    pub(super) fn complete_step(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(c) = self.completion.as_mut() {
            c.chosen = (c.chosen as isize + by).rem_euclid(c.items.len() as isize) as usize;
            cx.notify();
        }
    }

    /// The chosen completion replaces the word (a space after it).
    pub(super) fn complete_take(&mut self, cx: &mut Context<Self>) {
        let (Some(c), Some(composer)) = (self.completion.take(), self.composer.clone()) else { return };
        let Some((text, _)) = c.items.get(c.chosen) else { return };
        let with_space = format!("{text} ");
        composer.update(cx, |input, cx| input.replace_range(c.range.clone(), &with_space, cx));
        cx.notify();
    }

    /// Files dropped on the conversation: pictures go with the next message (Claude sees
    /// them), anything else is mentioned in the composer (`@path`; a Notes chat's kept in its
    /// vault first).
    pub fn dropped(&mut self, paths: &[std::path::PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let Some(composer) = self.composer.clone() else { return };
        let (pictures, others): (Vec<_>, Vec<_>) = paths.iter().cloned().partition(|p| crate::files::picture_format(p).is_some());
        // A Notes chat's: kept in the vault first (`.loom/files/`), for a note to link: its
        // agent never brings in a file by its path on this device.
        if let Some(vault) = self.agent_cwd().and_then(|cwd| loom_core::vault::of_chat(&cwd))
            && !others.is_empty()
        {
            let composer = composer.clone();
            let staged = cx.background_executor().spawn(async move {
                others
                    .iter()
                    .map(|p| {
                        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        std::fs::read(p).and_then(|bytes| loom_core::vault::stage(&vault, &name, &bytes)).map_err(|e| format!("{}: {e}", p.display()))
                    })
                    .collect::<Vec<_>>()
            });
            cx.spawn(async move |_, cx| {
                let mut mentions = String::new();
                for result in staged.await {
                    match result {
                        Ok(path) => mentions.push_str(&format!("@{path} ")),
                        Err(why) => conn::tell_error(&format!("Not kept in the vault: {why}")),
                    }
                }
                composer.update(cx, |input, cx| {
                    let at = input.selection();
                    input.replace_range(at, &mentions, cx);
                })
            })
            .detach();
        } else if !others.is_empty() {
            let mentions: String = others.iter().map(|p| format!("@{} ", p.display())).collect();
            composer.update(cx, |input, cx| {
                let at = input.selection();
                input.replace_range(at, &mentions, cx);
            });
        }
        composer.read(cx).focus_handle(cx).focus(window, cx);
        if pictures.is_empty() {
            return;
        }
        // Read off the window's thread: a photo can be megabytes. Too heavy for one message (or
        // unreadable), one is left out and said so.
        let read = cx.background_executor().spawn(async move {
            let (mut taken, mut left) = (Vec::new(), Vec::new());
            for p in pictures {
                let small = std::fs::metadata(&p).is_ok_and(|m| m.len() <= super::draft::MAX_PICTURES as u64);
                match (small, crate::files::picture_format(&p), small.then(|| std::fs::read(&p).ok()).flatten()) {
                    (true, Some(format), Some(bytes)) => taken.push(std::sync::Arc::new(gpui::Image::from_bytes(format, bytes))),
                    _ => left.push(p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
                }
            }
            (taken, left)
        });
        cx.spawn(async move |this, cx| {
            let (taken, left) = read.await;
            if !left.is_empty() {
                conn::tell_error(&format!("Not attached (over {} MB or unreadable): {}", super::draft::MAX_PICTURES >> 20, left.join(", ")));
            }
            this.update(cx, |c, cx| {
                c.attach(taken, cx);
            })
            .ok();
        })
        .detach();
    }

    /// The paperclip beside the microphone: the desktop's file picker, for pictures to send with
    /// the next message.
    fn attach_button(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        loom_ui::focus::ring(div(), theme)
            .id("attach")
            .role(A11yRole::Button)
            .tab_index(0)
            .map(|d| crate::tips::tip_label(d, "Attach pictures".to_owned(), None))
            .size(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .hover(|d| d.bg(theme.hover()))
            .on_click(cx.listener(|c, _, window, cx| c.pick_pictures(window, cx)))
            .child(crate::icons::icon(crate::icons::PAPERCLIP, theme.quiet, 16.))
    }

    /// Files picked in the desktop's picker, taken as if dropped.
    fn pick_pictures(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach".into()) });
        cx.spawn_in(window, async move |this, cx| match paths.await {
            Ok(Ok(Some(paths))) => {
                this.update_in(cx, |c, window, cx| c.dropped(&paths, window, cx)).ok();
            }
            // (closed without a choice)
            Ok(Ok(None)) | Err(_) => {}
            Ok(Err(err)) => {
                loom_core::log::write("loom window", &format!("no file picker: {err:#}"));
                conn::tell_error("No file picker opened: xdg-desktop-portal and one for your desktop are needed. Paste or drop the picture instead.");
            }
        })
        .detach();
    }

    /// Files copied in a file manager and pasted (their paths or file:// links, one a line):
    /// taken as if dropped (pictures attached, the rest mentioned); else the paste goes on.
    pub(super) fn paste_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else { return };
        if let Some(paths) = pasted_files(&text) {
            cx.stop_propagation();
            self.dropped(&paths, window, cx);
        }
    }

    /// The pictures to send, in the composer: a square of each, cropped to fill it, and a
    /// button taking it out.
    pub(super) fn pictures(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        const SIDE: f32 = 64.;
        (!self.images.is_empty()).then(|| {
            div().flex().flex_wrap().gap(px(8.)).px(px(12.)).pt(px(10.)).children(self.images.iter().enumerate().map(|(i, image)| {
                div()
                    .relative()
                    .size(px(SIDE))
                    .flex_shrink_0()
                    .child(render::picture_square(gpui::img(image.clone()).id(("picture", i)).aria_label(format!("Picture {} to send", i + 1)), SIDE, theme.fg.opacity(0.18)))
                    .child(
                        div()
                            .id(("drop-picture", i))
                            .role(A11yRole::Button)
                            .aria_label(format!("Take out picture {}", i + 1))
                            .tab_index(0)
                            .absolute()
                            .top(px(-6.))
                            .right(px(-6.))
                            .size(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .border_1()
                            .border_color(theme.line)
                            .bg(theme.pane)
                            .text_size(px(12.))
                            .text_color(theme.fg)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.bubble))
                            .child(crate::icons::icon(crate::icons::CLOSE, theme.fg, 12.))
                            .on_click(cx.listener(move |c, _, _, cx| {
                                if i < c.images.len() {
                                    c.images.remove(i);
                                }
                                cx.notify();
                            })),
                    )
            }))
        })
    }

    /// The completion list above the composer.
    pub(super) fn completion_list(&self, theme: &Theme) -> Option<impl IntoElement + use<>> {
        let c = self.completion.as_ref()?;
        Some(
            div().w_full().child(
                div()
                    .id("completion")
                    .role(A11yRole::ListBox)
                    .aria_label("Completions")
                    .w_full()
                    .max_w(px(COLUMN_MAX))
                    .flex()
                    .flex_col()
                    .p(px(4.))
                    .mb(px(4.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.line)
                    .bg(theme.pane)
                    .text_size(px(13.))
                    .children(c.items.iter().enumerate().map(|(i, (text, about))| {
                        div()
                            .id(("completion-item", i))
                            .role(A11yRole::ListBoxOption)
                            .aria_label(if about.is_empty() { text.clone() } else { format!("{text}: {about}") })
                            .aria_selected(i == c.chosen)
                            .flex()
                            .gap(px(10.))
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(6.))
                            .when(i == c.chosen, |d| d.bg(theme.bubble))
                            .child(div().font(fonts::font(fonts::MONO, gpui::FontWeight::NORMAL)).child(text.clone()))
                            .child(div().flex_1().truncate().text_color(theme.quiet).child(about.clone()))
                    })),
            ),
        )
    }
}
