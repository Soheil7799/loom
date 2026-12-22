//! New agents: in a project, a worktree or a pair; trusting a project; worktree git, reviews and recipes.

use super::*;

impl Agents {
    /// The project in front: the open project page's, else the shown agent's (none in the
    /// overview, the Notes, or with no agent open).
    pub(super) fn project_in_front(&self, cx: &App) -> Option<PathBuf> {
        if let Some(board) = self.page.clone().and_then(|p| p.downcast::<Board>().ok()) {
            return Some(board.read(cx).project().to_path_buf());
        }
        if self.view != View::Workshop || self.page.is_some() || self.shown.is_none() {
            return None;
        }
        self.focused.and_then(|id| self.agents().iter().find(|&a| a.id == id).cloned()).map(|a| a.project)
    }

    /// Ctrl+N: a new agent in the project in front at once; with none, its project picked.
    pub(super) fn new_agent_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.project_in_front(cx) {
            Some(folder) => self.run_then_focus("new_agent", json!({ "folder": folder }), window, cx),
            None => self.new_agent(window, cx),
        }
    }

    /// A new agent in a project picked (the one in front first, then the most recently used),
    /// or a past conversation picked up again (they come in as loomd finds them).
    pub(super) fn new_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // No project to start it in: one is opened first (an empty list offered nothing).
        if self.bare() {
            return self.open_folder_dialog(window, cx);
        }
        let agents = self.agents();
        let focused_project = self.project_in_front(cx).or_else(|| self.focused.and_then(|id| agents.iter().find(|a| a.id == id)).map(|a| a.project.clone()));
        let mut projects = (*self.projects()).clone();
        projects.sort_by_key(|p| likelihood(&p.path, focused_project.as_deref(), &agents));
        let items = projects.iter().map(|p| (format!("new\u{1f}{}", p.path.display()), format!("New agent in {}", p.name))).collect();
        let picker = cx.new(|cx| {
            let mut picker = Picker::new("New agent, or a past conversation", items, window, cx);
            picker.set_foot("Enter here · Alt+Enter in its own worktree", cx);
            picker
        });
        // Alt+Enter on a project: the agent in a worktree of its own (the branch's name asked).
        cx.subscribe_in(&picker, window, |a, _, crate::picker::ElsewhereOf(id): &crate::picker::ElsewhereOf, window, cx| {
            if let Some(folder) = id.strip_prefix("new\u{1f}") {
                a.close_overlay(window, cx);
                a.new_worktree_agent(PathBuf::from(folder), window, cx);
            }
        })
        .detach();
        cx.subscribe_in(&picker, window, |a, _, Picked(id): &Picked, window, cx| {
            a.close_overlay(window, cx);
            let parts: Vec<&str> = id.split('\u{1f}').collect();
            let (method, params) = match parts.as_slice() {
                ["new", folder] => ("new_agent", json!({ "folder": folder })),
                ["resume", session, folder, title] => ("resume", json!({ "session": session, "folder": folder, "title": title })),
                _ => return,
            };
            a.run_then_focus(method, params, window, cx);
        })
        .detach();
        // The focused project's past conversations, added when loomd has read them.
        if let Some(folder) = focused_project {
            let (done, answer) = async_channel::bounded::<Vec<Value>>(1);
            conn::command_then("loom window", "past_conversations", json!({ "folder": folder }), move |result| {
                let _ = done.try_send(result.and_then(|r| r["conversations"].as_array().cloned()).unwrap_or_default());
            });
            let picker = picker.downgrade();
            cx.spawn(async move |_, cx| {
                if let Ok(past) = answer.recv().await {
                    let more = past
                        .iter()
                        .take(50)
                        .filter_map(|c| {
                            let (session, folder) = (c["session"].as_str()?, c["folder"].as_str()?);
                            let title = c["title"].as_str().unwrap_or("A past conversation");
                            Some((format!("resume\u{1f}{session}\u{1f}{folder}\u{1f}{title}"), format!("Resume: {title}")))
                        })
                        .collect();
                    picker.update(cx, |p, cx| p.extend(more, cx)).ok();
                }
            })
            .detach();
        }
        self.show_overlay(picker, window, cx);
    }

    /// Ctrl+Shift+N: a folder picked in the system's dialog, a new agent in it.
    pub(super) fn open_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Open".into()) });
        cx.spawn_in(window, async move |this, cx| {
            if let Some(paths) = crate::picker::chosen(paths, crate::picker::NO_FOLDER_PICKER).await
                && let Some(folder) = paths.into_iter().next()
            {
                this.update_in(cx, |a, window, cx| a.run_then_focus("new_agent", json!({ "folder": folder }), window, cx)).ok();
            }
        })
        .detach();
    }

    /// Runs `method` (new_agent, resume), then focuses the agent it answers with.
    pub(crate) fn run_then_focus(&mut self, method: &'static str, params: Value, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_page(move |a, window, cx| a.run_and_focus(method, params, window, cx), window, cx);
    }

    fn run_and_focus(&mut self, method: &str, params: Value, window: &mut Window, cx: &mut Context<Self>) {
        let (done, answer) = async_channel::bounded::<Option<u32>>(1);
        conn::command_then("loom window", method, params, move |result| {
            let _ = done.try_send(result.and_then(|r| r["agent"].as_str().and_then(|a| a.parse().ok())));
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Some(agent)) = answer.recv().await {
                this.update_in(cx, |a, window, cx| a.focus(agent, window, cx)).ok();
            }
        })
        .detach();
    }

    /// A branch's name asked for, then an agent in a worktree of its own on it (a new branch
    /// from what `project` has checked out, in a folder beside it), focused.
    pub(crate) fn new_worktree_agent(&mut self, project: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.new(|cx| Picker::ask("New agent in a worktree of its own", "The new branch's name, then Enter", window, cx));
        cx.subscribe_in(&picker, window, move |a, _, Picked(branch): &Picked, window, cx| {
            let branch = branch.trim();
            if branch.is_empty() {
                return;
            }
            a.close_overlay(window, cx);
            a.show_toast(format!("Making the worktree for {branch}…"), cx);
            a.run_then_focus("new_worktree_agent", json!({ "project": project, "branch": branch }), window, cx);
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }

    /// A project's worktrees (git worktree list), each said merged into its default branch or
    /// not, clean or not, and whether an open agent works in it. The merged, clean, unused ones
    /// are offered for removal, in one confirm; nothing else is removed from here, nothing forced.
    pub(crate) fn worktree_list(&mut self, project: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let agents: Vec<(u32, PathBuf)> = self.agents_cwds();
        let busy = self.busy_dirs(cx);
        let root = project.clone();
        let listing = cx.background_spawn(async move {
            let all = loom_core::worktrees::list(&project)?;
            // (git's folders are canonical: the agents' as well, to compare)
            let canonical = |dir: PathBuf| std::fs::canonicalize(&dir).unwrap_or(dir);
            let agents: Vec<(u32, PathBuf)> = agents.into_iter().map(|(id, cwd)| (id, canonical(cwd))).collect();
            let busy: Vec<PathBuf> = busy.into_iter().map(canonical).collect();
            Ok::<_, String>(all.into_iter().map(|w| (agents.iter().find(|(_, cwd)| cwd.starts_with(&w.dir)).map(|(id, _)| *id), loom_core::worktrees::in_use(&w.dir, &busy), w)).collect::<Vec<_>>())
        });
        cx.spawn_in(window, async move |this, cx| {
            let listed = listing.await;
            this.update_in(cx, |a, window, cx| match listed {
                Ok(all) if all.is_empty() => a.show_toast("No worktrees besides the project's own checkout.".into(), cx),
                Ok(all) => a.show_worktrees(root, all, window, cx),
                Err(why) => a.show_error(why, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Each open agent's folder.
    fn agents_cwds(&self) -> Vec<(u32, PathBuf)> {
        let items = self.feeds.agents.as_ref().map(|f| f.items().to_vec()).unwrap_or_default();
        items.iter().filter_map(|a| Some((a["id"].as_str()?.parse().ok()?, PathBuf::from(a["cwd"].as_str()?)))).collect()
    }

    /// Folders in use besides each open agent's own: those agents may work in too, and where
    /// running jobs run.
    fn busy_dirs(&self, cx: &App) -> Vec<PathBuf> {
        let items = self.feeds.agents.as_ref().map(|f| f.items().to_vec()).unwrap_or_default();
        let mut busy: Vec<PathBuf> = items.iter().flat_map(|a| a["dirs"].as_array().cloned().unwrap_or_default()).filter_map(|d| d.as_str().map(PathBuf::from)).collect();
        busy.extend(self.tray.read(cx).running_cwds());
        busy
    }

    /// Each worktree with the open agent in it and whether something else uses it (a job,
    /// an agent's extra folder).
    fn show_worktrees(&mut self, project: PathBuf, all: Vec<(Option<u32>, bool, loom_core::worktrees::Worktree)>, window: &mut Window, cx: &mut Context<Self>) {
        let titles = self.agents();
        let stale: Vec<PathBuf> = all.iter().filter(|(agent, used, w)| w.stale(agent.is_some() || *used)).map(|(_, _, w)| w.dir.clone()).collect();
        let name = |w: &loom_core::worktrees::Worktree| w.branch.clone().unwrap_or_else(|| w.dir.file_name().map_or_else(|| w.dir.display().to_string(), |n| format!("{} (detached)", n.to_string_lossy())));
        let mut items: Vec<crate::picker::Item> = Vec::new();
        if !stale.is_empty() {
            let n = stale.len();
            items.push(crate::picker::Item::new("remove", format!("Remove {n} merged worktree{} no agent uses…", if n == 1 { "" } else { "s" })).group("Clean up").keywords("delete prune stale"));
        }
        for (agent, used, w) in &all {
            let user = agent.and_then(|id| titles.iter().find(|t| t.id == id)).map(|t| format!("{} works there", t.title));
            let said = [
                if w.merged { "merged" } else { "not merged" }.to_owned(),
                if w.dirty { "changes not committed" } else { "clean" }.to_owned(),
                user.unwrap_or_else(|| if *used { "a job or an agent uses it" } else { "no agent" }.to_owned()),
            ];
            let id = agent.map_or_else(|| format!("dir:{}", w.dir.display()), |id| format!("agent:{id}"));
            let group = if w.stale(agent.is_some() || *used) { "Can be removed" } else { "Kept" };
            items.push(crate::picker::Item::new(id, format!("{} · {}", name(w), said.join(" · "))).group(group).keywords(w.dir.to_string_lossy().into_owned()));
        }
        let names: Vec<String> = all.iter().filter(|(_, _, w)| stale.contains(&w.dir)).map(|(_, _, w)| name(w)).collect();
        let picker = cx.new(|cx| {
            let mut picker = Picker::new("Worktrees of this project", items, window, cx);
            picker.set_foot("Enter on one an agent works in opens it", cx);
            picker
        });
        cx.subscribe_in(&picker, window, move |a, _, Picked(id): &Picked, window, cx| {
            a.close_overlay(window, cx);
            if let Some(agent) = id.strip_prefix("agent:").and_then(|n| n.parse().ok()) {
                return a.focus(agent, window, cx);
            }
            if id != "remove" {
                return;
            }
            let (this, stale, project) = (cx.entity().downgrade(), stale.clone(), project.clone());
            let dialog = cx.new(|cx| {
                loom_ui::dialog::Dialog::new(
                    "Remove these worktrees?",
                    format!("{}: merged into the default branch, nothing uncommitted, no agent in them. Each folder is deleted (files git ignores too) and its branch with it.", names.join(", ")),
                    cx,
                )
                .destructive()
                .button("Keep them", |_, _| {}, cx)
                .button("Remove them", move |_, cx| {
                    this.update(cx, |a, cx| {
                        let mut busy = a.busy_dirs(cx);
                        busy.extend(a.agents_cwds().into_iter().map(|(_, cwd)| cwd));
                        let (project, stale) = (project.clone(), stale.clone());
                        a.git_toast(move || {
                            // Listed again: one an agent or a job came to, or that changed, since
                            // the list was made is kept.
                            let dirs = loom_core::worktrees::still_stale(&project, &stale, &busy)?;
                            let since = match stale.len() - dirs.len() {
                                0 => String::new(),
                                n => format!(" {n} kept: in use or changed since."),
                            };
                            // Never forced: git refuses a worktree with changes, and an unmerged branch is kept.
                            let (removed, failed): (Vec<_>, Vec<_>) = dirs.iter().map(|d| loom_core::worktrees::remove(d).map_err(|e| format!("{}: {e}", d.display()))).partition(Result::is_ok);
                            let failed: Vec<String> = failed.into_iter().filter_map(Result::err).collect();
                            if failed.is_empty() {
                                Ok(format!("Removed {} worktree{}.{since}", removed.len(), if removed.len() == 1 { "" } else { "s" }))
                            } else {
                                Err(format!("Removed {}; kept {}.{since}", removed.len(), failed.join("; ")))
                            }
                        }, cx);
                    })
                    .ok();
                }, cx)
            });
            a.show_dialog(dialog, window, cx);
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }

    /// The project at `root` trusted, asked first with what it will run: its own Claude
    /// settings (hooks, env, .mcp.json servers) run for its agents from their next start.
    pub(super) fn trust_project(&mut self, project: &std::path::Path, window: &mut Window, cx: &mut Context<Self>) {
        // what its folder runs (a subfolder of its repository reads its own files too)
        let found = loom_core::trust::risky(project);
        let root = loom_core::trust::root(project);
        let root = root.as_path();
        let root = root.to_string_lossy().into_owned();
        let this = cx.entity().downgrade();
        let dialog = cx.new(|cx| {
            loom_ui::dialog::Dialog::new(
                "Trust this project's Claude settings?",
                format!("Its agents will run what its files set up: {}. These run as you, on this machine. Trust only a project whose .claude folder and .mcp.json you know.", found.join(", ")),
                cx,
            )
            .button("Not now", |_, _| {}, cx)
            .button("Trust it", move |_, cx| {
                this.update(cx, |a, cx| {
                    // (read now: another change made while this was open stays)
                    let mut all: Vec<Value> = a.settings()["trusted_projects"].as_array().cloned().unwrap_or_default();
                    if !all.iter().any(|p| p.as_str() == Some(&root)) {
                        all.push(json!(root));
                    }
                    crate::settings::Settings::save("trusted_projects", Value::Array(all));
                    a.show_toast("Trusted: its hooks, env and servers load when its agents start again (Retry a refused one, Restart a running one).".into(), cx);
                })
                .ok();
            }, cx)
        });
        self.show_dialog(dialog, window, cx);
    }

    /// The shell command each new worktree of `project` runs first (a job of its agent's),
    /// asked for; `-` clears it.
    pub(crate) fn worktree_setup(&mut self, project: String, window: &mut Window, cx: &mut Context<Self>) {
        let title = match self.settings()["worktree_setup"][&project].as_str() {
            Some(now) => format!("Worktree setup (now: {now})"),
            None => "Worktree setup".to_owned(),
        };
        let picker = cx.new(|cx| Picker::ask(title, "A command each new worktree runs first (npm ci, cargo fetch…; $LOOM_PORT is its own port); - clears it", window, cx));
        cx.subscribe_in(&picker, window, move |a, _, Picked(command): &Picked, window, cx| {
            let command = command.trim();
            a.close_overlay(window, cx);
            if command.is_empty() {
                return;
            }
            let mut all = a.settings()["worktree_setup"].as_object().cloned().unwrap_or_default();
            if command == "-" {
                all.remove(&project);
            } else {
                all.insert(project.clone(), json!(command));
            }
            crate::settings::Settings::save("worktree_setup", Value::Object(all));
            a.show_toast(if command == "-" { "No setup for new worktrees.".to_owned() } else { format!("New worktrees run {command} first, in the Jobs panel.") }, cx);
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }

    /// `worktree_merge` or `worktree_remove` on agent `id`: what git said, in a toast. A merge
    /// that conflicts (loomd undid it) is handed to the agent: a message drafted in its box.
    pub(crate) fn worktree_git(&mut self, id: u32, method: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        // Removing closes the agent and deletes its folder (its ignored files too): asked first.
        if method == "worktree_remove" {
            let this = cx.entity().downgrade();
            let dialog = cx.new(|cx| {
                loom_ui::dialog::Dialog::new("Remove its worktree?", "The agent closes and its folder is deleted, files git ignores (an installed node_modules, a copied .env) too. Its branch stays unless it was merged.", cx)
                    .destructive()
                    .button("Keep it", |_, _| {}, cx)
                    .button("Remove it", move |window, cx| {
                        this.update(cx, |a, cx| a.worktree_git_now(id, "worktree_remove", window, cx)).ok();
                    }, cx)
            });
            return self.show_dialog(dialog, window, cx);
        }
        // Merging files other agents edited lately: asked first, naming them (Review lists them).
        if method == "worktree_merge" {
            let (told, answer) = async_channel::bounded::<Vec<Value>>(1);
            conn::command_result("loom window", "overlaps", json!({ "agent": id.to_string() }), move |result| {
                // (not known: merged as asked; the merge itself still refuses a conflict)
                let _ = told.try_send(result.map(|r| r["overlaps"].as_array().cloned().unwrap_or_default()).unwrap_or_default());
            });
            cx.spawn_in(window, async move |this, cx| {
                let Ok(overlaps) = answer.recv().await else { return };
                this.update_in(cx, |a, window, cx| {
                    let Some(warning) = crate::review::merge_warning(&overlaps) else { return a.worktree_git_now(id, method, window, cx) };
                    let this = cx.entity().downgrade();
                    let dialog = cx.new(|cx| {
                        loom_ui::dialog::Dialog::new("Merge anyway?", warning, cx).button("Not now", |_, _| {}, cx).button("Merge it", move |window, cx| {
                            this.update(cx, |a, cx| a.worktree_git_now(id, method, window, cx)).ok();
                        }, cx)
                    });
                    a.show_dialog(dialog, window, cx);
                })
                .ok();
            })
            .detach();
            return;
        }
        self.worktree_git_now(id, method, window, cx);
    }

    pub(super) fn worktree_git_now(&mut self, id: u32, method: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let (done, answer) = async_channel::bounded::<Result<Value, String>>(1);
        conn::command_result("loom window", method, json!({ "agent": id.to_string() }), move |result| {
            let _ = done.try_send(result.map_err(|e| e.to_string()));
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = answer.recv().await else { return };
            this.update_in(cx, |a, window, cx| match result {
                Ok(answer) => a.show_toast(answer["said"].as_str().unwrap_or("Done.").to_owned(), cx),
                Err(said) => {
                    a.show_error(said.clone(), cx);
                    let Some(base) = conflict_base(&said) else { return };
                    let text = format!("Merging your branch back into {base} conflicts (loom undid the merge). Here in your worktree, merge {base} into your branch, resolve the conflicts, check it builds and its tests pass, and commit. Then tell me it is ready to merge back.");
                    a.focus_then(id, move |a, window, cx| {
                        if let Some(chat) = a.shown.clone() {
                            chat.update(cx, |c, cx| c.add_to_composer(&text, window, cx));
                        }
                    }, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Pairing (worktrees.rs), asked first: agent `id`'s branch checked out in its project's
    /// main checkout, detached, for the user to run and try.
    pub(crate) fn pair(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let cwd = self.feeds.agents.as_ref().and_then(|f| f.items().iter().find(|a| a["id"].as_str() == Some(&id.to_string())).and_then(|a| a["cwd"].as_str().map(PathBuf::from)));
        let Some((dir, project)) = cwd.and_then(|dir| loom_core::worktrees::made_from(&dir).map(|project| (dir, project))) else { return };
        let name = project.file_name().map_or_else(|| project.display().to_string(), |n| n.to_string_lossy().into_owned());
        let this = cx.entity().downgrade();
        let dialog = cx.new(|cx| {
            loom_ui::dialog::Dialog::new(
                format!("Check out its branch in {name}?"),
                format!("{name}'s folder goes to the branch's latest commit, detached: git won't check out a branch its worktree has. Run and try it there; commits made there land on no branch. Stop pairing puts {name} back on what it has now. Refused while {name} has changes not committed."),
                cx,
            )
            .button("Not now", |_, _| {}, cx)
            .button("Pair", move |_, cx| {
                let dir = dir.clone();
                // (asked at the click: an agent may have started a turn while the dialog was up)
                let canonical = |p: &std::path::Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
                let project = canonical(&project);
                this.update(cx, |a, cx| {
                    let main_busy = a.feeds.agents.as_ref().is_some_and(|f| f.items().iter().any(|a| a["busy"] == true && a["cwd"].as_str().is_some_and(|cwd| canonical(std::path::Path::new(cwd)).starts_with(&project))));
                    a.git_toast(move || loom_core::worktrees::pair(&dir, main_busy), cx)
                })
                .ok();
            }, cx)
        });
        self.show_dialog(dialog, window, cx);
    }

    /// Pairing stopped: the main checkout of agent `id`'s project back on what it had before.
    pub(crate) fn unpair(&mut self, id: u32, cx: &mut Context<Self>) {
        let cwd = self.feeds.agents.as_ref().and_then(|f| f.items().iter().find(|a| a["id"].as_str() == Some(&id.to_string())).and_then(|a| a["cwd"].as_str().map(PathBuf::from)));
        if let Some(project) = cwd.and_then(|dir| loom_core::worktrees::made_from(&dir)) {
            self.git_toast(move || loom_core::worktrees::unpair(&project), cx);
        }
    }

    /// `git` run off the UI's thread; what it said, in a toast (a refusal's stays until closed).
    pub(super) fn git_toast(&mut self, git: impl FnOnce() -> Result<String, String> + Send + 'static, cx: &mut Context<Self>) {
        let done = cx.background_spawn(async move { git() });
        cx.spawn(async move |this, cx| {
            let said = done.await;
            this.update(cx, |a, cx| {
                if let Some(board) = a.page.clone().and_then(|p| p.downcast::<Board>().ok()) {
                    board.update(cx, |b, cx| b.reread_paired(cx));
                }
                match said {
                    Ok(said) => a.show_toast(said, cx),
                    Err(why) => a.show_error(why, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// A new agent in agent `id`'s folder, started in plan mode (it can't edit), asked to
    /// review `id`'s uncommitted changes; focused once loomd has made it.
    pub(crate) fn review_agent(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.feeds.agents.as_ref().and_then(|f| f.items().iter().find(|a| a["id"].as_str() == Some(&id.to_string())).cloned()) else { return };
        let title = item["title"].as_str().unwrap_or("the agent").to_owned();
        let folder = item["cwd"].as_str().or(item["project_id"].as_str()).unwrap_or_default().to_owned();
        // The files it changed (loomd keeps them), named in the brief beside what git says.
        let (done, answer) = async_channel::bounded::<Vec<String>>(1);
        conn::command_then("loom window", "changes", json!({ "agent": id.to_string() }), move |result| {
            let files = result.and_then(|r| r["files"].as_array().cloned()).unwrap_or_default().iter().filter_map(|f| f["path"].as_str().map(str::to_owned)).collect();
            let _ = done.try_send(files);
        });
        cx.spawn_in(window, async move |this, cx| {
            let files = answer.recv().await.unwrap_or_default();
            let params = json!({ "folder": folder, "title": format!("Review of {title}"), "mode": "plan", "brief": review_brief(&title, &files) });
            this.update_in(cx, |a, window, cx| a.run_then_focus("new_agent", params, window, cx)).ok();
        })
        .detach();
    }

    /// A recipe run on the agent in view: its steps sent one per turn (loomd's `run_recipe`).
    pub(crate) fn choose_recipe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = self.focused() else {
            return self.show_toast("Open an agent to run a recipe on it.".into(), cx);
        };
        let recipes = loom_core::recipes::list();
        let mut items: Vec<crate::picker::Item> = recipes
            .iter()
            .enumerate()
            .map(|(i, (name, bounds, steps))| {
                let label = match bounds.describe() {
                    settled if settled.is_empty() => format!("{name} · {} steps", steps.len()),
                    settled => format!("{name} · {} steps · {settled}", steps.len()),
                };
                crate::picker::Item::new(format!("{i}"), label).keywords(steps.first().cloned().unwrap_or_default())
            })
            .collect();
        items.push(crate::picker::Item::new("edit", "Edit recipes… (a Markdown file each, steps between --- lines; verify:, max-turns:, max-minutes:, quiet: lines as front matter, between a first --- line and the next)").keywords("folder new change"));
        let picker = cx.new(|cx| Picker::new("Run which recipe? Each step goes when the turn before it ends.", items, window, cx));
        cx.subscribe_in(&picker, window, move |a, _, Picked(id): &Picked, window, cx| {
            a.close_overlay(window, cx);
            if id == "edit" {
                return cx.open_with_system(&loom_core::recipes::folder());
            }
            let Some((_, bounds, steps)) = id.parse::<usize>().ok().and_then(|i| recipes.get(i)) else { return };
            let count = steps.len();
            let (done, answer) = async_channel::bounded::<Result<(), String>>(1);
            let mut params = bounds.to_params();
            params["agent"] = json!(agent.to_string());
            params["steps"] = json!(steps);
            conn::command_result("loom window", "run_recipe", params, move |result| {
                let _ = done.try_send(result.map(|_| ()).map_err(|e| e.to_string()));
            });
            cx.spawn_in(window, async move |this, cx| {
                let Ok(result) = answer.recv().await else { return };
                this.update(cx, |a, cx| match result {
                    Ok(()) => a.show_toast(format!("Recipe started: {count} steps, one per turn. Esc ends it."), cx),
                    Err(err) => a.show_error(err, cx),
                })
                .ok();
            })
            .detach();
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }
}

/// How likely `project` is to get the next agent (lower first): the one in front, then by
/// when an agent of it was last used, then the never used in the sidebar's order.
pub(super) fn likelihood(project: &std::path::Path, in_front: Option<&std::path::Path>, agents: &[SideAgent]) -> (bool, std::cmp::Reverse<u64>) {
    let used = agents.iter().filter(|a| a.project == project).map(|a| a.used).max().unwrap_or(0);
    (in_front != Some(project), std::cmp::Reverse(used))
}

/// The branch a worktree's merge conflicted with, from what loomd said ("<branch> didn't
/// merge into <base> (nothing changed): …"; worktrees::merge).
pub(super) fn conflict_base(said: &str) -> Option<&str> {
    // (only a conflict: a dirty checkout, say, is nothing for the agent to resolve)
    if !said.contains("CONFLICT") {
        return None;
    }
    said.split(" didn't merge into ").nth(1).and_then(|rest| rest.split(" (nothing changed)").next())
}

/// The first message of a review of agent `title`'s uncommitted changes (`files`: the ones it
/// created or changed, as loomd kept them).
pub(super) fn review_brief(title: &str, files: &[String]) -> String {
    let listed = if files.is_empty() { "It listed no files of its own: go by git.".to_owned() } else { format!("The files it created or changed: {}.", files.join(", ")) };
    format!(
        "Review the uncommitted changes another agent, \"{title}\", made in this folder. You only read: don't edit, write, revert or commit anything. Start with git status, git diff and git diff --staged. {listed} Look for bugs and risks: wrong logic, missed edge cases, errors swallowed, data that could be lost, security holes, missing tests. Skip style and naming. For each finding give the evidence: file:line, and the command you ran with its output. End with the findings ranked, the worst first; if you find nothing, say so plainly."
    )
}
