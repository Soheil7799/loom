//! The Claude page: loom's Claude folder (skills, agents, commands, hooks, allow rules).

use super::*;

/// What the Claude page shows: the allow rules (file, where, rule), and each kind's items.
pub(super) struct ClaudePage {
    rules: Vec<(std::path::PathBuf, String, String)>,
    items: Vec<(Kind, Vec<Item>)>,
    /// Why making a new one failed (its kind, the reason).
    problem: Option<(Kind, String)>,
}

impl ClaudePage {
    pub(super) fn read() -> ClaudePage {
        let app_id = std::env::var("LOOM_APP_ID").unwrap_or_else(|_| crate::APP_ID.to_owned());
        ClaudePage { rules: loom_core::plugin::allow_rules(&app_id), items: Kind::ALL.iter().map(|k| (*k, loom_core::plugin::items(*k))).collect(), problem: None }
    }
}

impl Settings {
    /// A new skill, agent or command named `name`, its file opened to write it.
    pub(super) fn create(&mut self, kind: Kind, name: &str, cx: &mut Context<Self>) {
        match loom_core::plugin::create(kind, name) {
            Ok(file) => {
                loom_core::plugin::changed();
                cx.open_with_system(&file);
                self.claude = Some(ClaudePage::read());
                if let Some((_, input)) = self.new_names.iter().find(|(k, _)| *k == kind) {
                    input.update(cx, |t, cx| t.set_text("", cx));
                }
            }
            Err(why) => {
                if let Some(page) = &mut self.claude {
                    page.problem = Some((kind, why));
                }
            }
        }
        cx.notify();
    }

    /// loom's Claude folder: its skills, agents and commands (on and off, edited, put back,
    /// made), its hooks, and the allow rules kept in its settings. Files open in the
    /// system's editor (the GPUI window has none yet).
    pub(super) fn claude_page(&self, body: Sheet, theme: &Theme, cx: &mut Context<Self>) -> Sheet {
        let Some(page) = &self.claude else { return body };
        let this = cx.entity().downgrade();
        let reread = move |cx: &mut App| {
            this.update(cx, |s, cx| {
                s.claude = Some(ClaudePage::read());
                cx.notify();
            })
            .ok();
        };
        let note = |text: String| div().text_size(px(12.)).text_color(theme.quiet).child(text);
        let row = |id: gpui::ElementId, title: String, detail: String| div().id(id).flex().items_center().gap(px(10.)).px(px(10.)).py(px(6.)).child(div().flex_1().min_w_0().flex().flex_col().child(title).when(!detail.is_empty(), |d| d.child(note(detail))));
        let folder = loom_core::plugin::dir();
        let mut body = body
            .section("Folder")
            .child(row("claude-folder".into(), folder.display().to_string(), "Skills, agents, commands and hooks only loom's agents use; claude in a terminal doesn't load them.".into()).child(small("open-claude-folder", "Open folder", theme, move |_, cx| cx.open_with_system(&folder))))
            .child(row("claude-hooks".into(), "Hooks".into(), "Commands run on Claude Code's events (a tool used, a turn ended).".into()).child(small("edit-hooks", "Edit", theme, |_, cx| cx.open_with_system(&loom_core::plugin::hooks_file()))))
            .child(div().px(px(10.)).child(note("Changes reach agents started or woken from now on.".into())));
        for (kind, items) in &page.items {
            body = body.section(kind.title());
            for item in items {
                let key = format!("{}-{}", kind.one(), item.name);
                let mut line = row(SharedString::from(format!("item-{key}")).into(), item.name.clone(), loom_core::plugin::short(&item.description));
                if item.shipped {
                    let (name, reread) = (item.name.clone(), reread.clone());
                    line = line.child(small(SharedString::from(format!("restore-{key}")), "Restore", theme, move |_, cx| match loom_core::plugin::restore(&name) {
                        Ok(()) => {
                            loom_core::plugin::changed();
                            reread(cx);
                        }
                        Err(why) => conn::tell_error(&format!("Not put back: {why}")),
                    }).aria_label(format!("Restore {}: loom's own version", item.name)));
                }
                if item.enabled {
                    let file = item.file.clone();
                    line = line.child(small(SharedString::from(format!("edit-{key}")), "Edit", theme, move |_, cx| cx.open_with_system(&file)).aria_label(format!("Edit {}", item.name)));
                }
                let (switched, reread) = (item.clone(), reread.clone());
                line = line.child(
                    small(SharedString::from(format!("switch-{key}")), if item.enabled { "On" } else { "Off" }, theme, move |_, cx| match loom_core::plugin::set_enabled(&switched, !switched.enabled) {
                        Ok(()) => {
                            loom_core::plugin::changed();
                            reread(cx);
                        }
                        Err(why) => conn::tell_error(&format!("Not switched: {why}")),
                    })
                    .aria_label(format!("{}: {}", item.name, if item.enabled { "on, press to switch off" } else { "off, press to switch on" }))
                    .when(item.enabled, |d| d.text_color(theme.ok)),
                );
                body = body.child(line);
            }
            if let Some((_, input)) = self.new_names.iter().find(|(k, _)| k == kind) {
                let problem = page.problem.as_ref().filter(|(k, _)| k == kind).map(|(_, why)| why.clone());
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .px(px(10.))
                        .py(px(6.))
                        .child(format!("New {}", kind.one()))
                        .child(note("Its name, then Enter: its file opens to write it.".into()))
                        .child(input.clone())
                        .children(problem.map(|why| div().text_size(px(12.)).text_color(theme.err).child(why))),
                );
            }
        }
        // Last, folded: the allow rules can run to dozens.
        body = body.section("Allowed without asking");
        let count = page.rules.len();
        if count == 0 {
            return body.child(div().px(px(10.)).child(note("No rules. “Allow for this session” on a question adds none: it ends with the agent.".into())));
        }
        let open = self.rules_open;
        let what = format!("{count} {} Claude may use without asking", if count == 1 { "command or tool" } else { "commands and tools" });
        body = body.child(
            row("rules-fold".into(), what, "Each one: where it's allowed, and Remove to be asked again.".into())
                .child(small("rules-toggle", if open { "Hide" } else { "Show" }, theme, {
                    let this = cx.entity().downgrade();
                    move |_, cx| {
                        this.update(cx, |s, cx| {
                            s.rules_open = !s.rules_open;
                            cx.notify();
                        })
                        .ok();
                    }
                })
                .aria_expanded(open)
                .aria_label(if open { "Hide the rules" } else { "Show the rules" })),
        );
        if !open {
            return body;
        }
        for (i, (file, place, rule)) in page.rules.iter().enumerate() {
            let (file, gone, reread) = (file.clone(), rule.clone(), reread.clone());
            body = body.child(row(("rule", i).into(), rule.clone(), place.clone()).child(
                small(("remove-rule", i), "Remove", theme, move |_, cx| match loom_core::plugin::remove_allow_rule(&file, &gone) {
                    Ok(()) => reread(cx),
                    Err(why) => conn::tell_error(&format!("The rule stays: {why}")),
                })
                .aria_label(format!("Remove the rule {rule}: Claude asks again")),
            ));
        }
        body
    }
}
