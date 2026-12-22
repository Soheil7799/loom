//! The right-click menus: an agent's, a project's, the sidebar's; and an agent peeked at.

use super::*;

/// Why an agent's item can't run while it works (the menu's detail line under it).
const WORKING: &str = "It is working: stop it first (Esc)";

impl Agents {
    /// `menu` shown at `at` until it is dismissed (then the window has the keys again).
    pub(super) fn open_menu(&mut self, menu: Entity<loom_ui::menu::Menu>, at: loom_ui::popover::Place, window: &mut Window, cx: &mut Context<Self>) {
        loom_ui::menu::show(self, |v| &mut v.menu, menu, at, window, cx, |v, window, cx| {
            v.focus_handle.focus(window, cx);
        });
    }

    /// A peek at agent `id` under its sidebar row (near the sidebar's top when it isn't
    /// drawn); the focus goes back where it was once it closes.
    pub(super) fn peek(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.row_bounds.borrow().get(&id).copied().map_or(loom_ui::popover::Place::At(gpui::point(px(24.), px(96.))), loom_ui::popover::Place::Below);
        self.peek_at(id, at, window, cx);
    }

    /// A peek at agent `id`, placed `at` (under a row of Home's, or the sidebar's).
    pub(super) fn peek_at(&mut self, id: u32, at: loom_ui::popover::Place, window: &mut Window, cx: &mut Context<Self>) {
        let Some(title) = self.agents().iter().find(|a| a.id == id).map(|a| a.title.clone()) else { return };
        let back = window.focused(cx);
        let peek = cx.new(|cx| crate::peek::Peek::new(id, title, window, cx));
        cx.subscribe_in(&peek, window, move |a, done, _: &gpui::DismissEvent, window, cx| {
            // (only this peek's closing: Space on another row may have opened the next)
            if a.peek.as_ref().is_none_or(|(p, _)| p != done) {
                return;
            }
            a.peek = None;
            if let Some(back) = &back {
                back.focus(window, cx);
            }
            cx.notify();
        })
        .detach();
        self.peek = Some((peek, at));
        cx.notify();
    }

    /// An agent's right-click menu.
    pub(super) fn agent_menu(&mut self, id: u32, at: impl Into<loom_ui::popover::Place>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.feeds.agents.as_ref().and_then(|f| f.items().iter().find(|a| a["id"].as_str() == Some(&id.to_string())).cloned()) else { return };
        let this = cx.entity().downgrade();
        let with = move |f: fn(&mut Agents, u32, &mut Window, &mut Context<Agents>)| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| {
                this.update(cx, |a, cx| f(a, id, window, cx)).ok();
            }
        };
        let say = move |method: &'static str, extra: Value| {
            move |_: &mut Window, _: &mut App| {
                let mut params = extra.clone();
                params["agent"] = json!(id.to_string());
                conn::command("loom window", method, params);
            }
        };
        let this_trust = cx.entity().downgrade();
        let with_path = move |path: PathBuf| {
            let this = this_trust.clone();
            move |window: &mut Window, cx: &mut App| {
                this.update(cx, |a, cx| a.trust_project(&path, window, cx)).ok();
            }
        };
        let busy = item["busy"] == true;
        let in_open = self.running.contains(&id);
        let awake = item["awake"] == true;
        let quiet = item["quiet"] == true;
        let cwd = PathBuf::from(item["cwd"].as_str().or(item["project_id"].as_str()).unwrap_or_default());
        let (project, collapsed) = (item["project_id"].as_str().unwrap_or_default().to_owned(), self.projects().iter().any(|p| p.path.to_string_lossy() == item["project_id"].as_str().unwrap_or_default() && p.collapsed));
        let made_from = loom_core::worktrees::made_from(&cwd);
        let in_worktree = made_from.is_some();
        let paired = made_from.is_some_and(|p| loom_core::worktrees::paired_from(&p).is_some());
        // its folder's own Claude settings run commands nobody trusted (trust.rs)
        let untrusted = !loom_core::trust::risky(&cwd).is_empty() && !loom_core::trust::trusted(&loom_core::trust::root(&cwd));
        let trust_at = cwd.clone();
        let (open, copy) = (cwd.clone(), cwd.to_string_lossy().into_owned());
        let menu = cx.new(|cx| {
            let menu = loom_ui::menu::Menu::new(format!("{}'s menu", item["title"].as_str().unwrap_or("The agent")), window, cx)
                .item("Open", with(|a, id, w, cx| a.focus(id, w, cx)))
                .enabled(self.focused != Some(id))
                .item("Peek and reply", with(|a, id, w, cx| a.peek(id, w, cx)))
                .hint("Space")
                .item(if awake { "Allow suspending when idle" } else { "Keep awake" }, say("set_awake", json!({ "awake": !awake })))
                .item(if quiet { "Show its desktop notices" } else { "Mute its desktop notices" }, say("set_quiet", json!({ "quiet": !quiet })))
                .section()
                .item("Rename…", with(|a, id, w, cx| {
                    a.focus_then(id, move |a, w, cx| a.rename_agent(id, w, cx), w, cx);
                }))
                .hint("F2")
                .item("Open its folder in the file manager", move |_, cx| cx.open_with_system(&open))
                .item("Copy its folder's path", move |_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone())))
                .item(if collapsed { "Unfold its project" } else { "Fold its project" }, move |_, _| {
                    conn::command("loom window", "set_collapsed", json!({ "project": project, "collapsed": !collapsed }));
                });
            let menu = if untrusted { menu.section().item("Trust this project's Claude settings…", with_path(trust_at.clone())) } else { menu };
            let menu = if in_worktree {
                let menu = menu.section()
                    .item("Merge its branch back", with(|a, id, w, cx| a.worktree_git(id, "worktree_merge", w, cx)))
                    .enabled_because(!paired, "Stop pairing first")
                    .item("Pair: check out its branch here…", with(|a, id, w, cx| a.pair(id, w, cx)));
                let menu = if paired { menu.item("Stop pairing", with(|a, id, _, cx| a.unpair(id, cx))) } else { menu };
                menu.item("Remove its worktree (closes it)", with(|a, id, w, cx| a.worktree_git(id, "worktree_remove", w, cx)))
                    .enabled_because(!busy && !paired, if paired { "Stop pairing first" } else { WORKING })
                    .danger()
            } else {
                menu
            };
            menu.section()
                .item("Review with a fresh read-only agent", with(|a, id, w, cx| a.review_agent(id, w, cx)))
                .section()
                .item("Suspend (free its memory)", say("suspend", json!({})))
                .enabled_because(item["status"] != "suspended" && !busy, if busy { WORKING } else { "It is suspended already" })
                // shortcut: no "stop the turn first?" question; Restart waits until it is idle.
                .item("Restart", say("restart", json!({})))
                .enabled_because(!busy, WORKING)
                .item("Rest (out of Open)", with(|a, id, w, cx| a.rest_agent(id, w, cx)))
                .hint("Ctrl+W")
                .enabled_because(in_open && super::working::refusal(&item, true).is_none(), super::working::refusal(&item, true).unwrap_or("It is not in Open"))
                .item("Remove", with(|a, id, w, cx| a.close_agent(id, w, cx)))
                .enabled_because(!busy, WORKING)
                .hint("Ctrl+Shift+W")
                .danger()
        });
        self.open_menu(menu, at.into(), window, cx);
    }

    /// A project's right-click menu.
    pub(super) fn project_menu(&mut self, path: PathBuf, at: gpui::Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.projects().iter().find(|&p| p.path == path).cloned() else { return };
        let this = cx.entity().downgrade();
        let id = path.to_string_lossy().into_owned();
        let (board, term, open, copy, fold, remove) = (path.clone(), path.clone(), path, id.clone(), id.clone(), id.clone());
        let collapsed = p.collapsed;
        let new_here = id.clone();
        let (worktree, setup, worktrees) = (PathBuf::from(&id), id.clone(), PathBuf::from(&id));
        // its own settings run commands nobody trusted (trust.rs): it can be trusted here
        let (trust_root, trust_project) = (loom_core::trust::root(&worktree), worktree.clone());
        let untrusted = !loom_core::trust::risky(&worktree).is_empty() && !loom_core::trust::trusted(&trust_root);
        let (up, down) = (id.clone(), id);
        let menu = cx.new(|cx| {
            let menu = loom_ui::menu::Menu::new(format!("{}'s menu", p.name), window, cx)
                .item("New agent here", loom_ui::menu::on(&this, move |a, w, cx| a.run_then_focus("new_agent", json!({ "folder": new_here }), w, cx)))
                .item("New agent in a worktree of its own…", loom_ui::menu::on(&this, move |a, w, cx| a.new_worktree_agent(worktree.clone(), w, cx)))
                .item("Worktree setup command…", loom_ui::menu::on(&this, move |a, w, cx| a.worktree_setup(setup.clone(), w, cx)))
                .item("Worktrees of this project…", loom_ui::menu::on(&this, move |a, w, cx| a.worktree_list(worktrees.clone(), w, cx)))
                .item("Board and conversations…", loom_ui::menu::on(&this, move |a, w, cx| a.open_board(board.clone(), w, cx)));
            // (with the new agents: what their start loads)
            let menu = if untrusted { menu.item("Trust this project's Claude settings…", loom_ui::menu::on(&this, move |a, w, cx| a.trust_project(&trust_project, w, cx))) } else { menu };
            menu.section()
                .item("Open in the file manager", move |_, cx| cx.open_with_system(&open))
                .item("Copy its path", move |_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone())))
                .item("Scratch terminal here", loom_ui::menu::on(&this, move |a, w, cx| a.show_terminal(term.clone(), w, cx)))
                .section()
                .item("Move up", move |_, _| conn::command("loom window", "move_project", json!({ "project": up, "by": -1 })))
                .item("Move down", move |_, _| conn::command("loom window", "move_project", json!({ "project": down, "by": 1 })))
                .item(if collapsed { "Show its agents" } else { "Hide its agents" }, move |_, _| {
                    conn::command("loom window", "set_collapsed", json!({ "project": fold, "collapsed": !collapsed }));
                })
                .section()
                .item("Remove from the sidebar", move |_, _| conn::command("loom window", "remove_project", json!({ "project": remove })))
                .danger()
        });
        self.open_menu(menu, at.into(), window, cx);
    }

    /// The sidebar's menu on its empty part.
    pub(super) fn sidebar_menu(&mut self, at: gpui::Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let projects = self.projects();
        let (any_shut, any_open) = (projects.iter().any(|p| p.collapsed), projects.iter().any(|p| !p.collapsed));
        let ids: Vec<String> = projects.iter().map(|p| p.path.to_string_lossy().into_owned()).collect();
        let all = move |collapsed: bool| {
            let ids = ids.clone();
            move |_: &mut Window, _: &mut App| {
                for id in &ids {
                    conn::command("loom window", "set_collapsed", json!({ "project": id, "collapsed": collapsed }));
                }
            }
        };
        let this = cx.entity().downgrade();
        let that = this.clone();
        let menu = cx.new(|cx| {
            loom_ui::menu::Menu::new("The sidebar's menu", window, cx)
                .item("New agent…", move |w, cx| {
                    this.update(cx, |a, cx| a.new_agent(w, cx)).ok();
                })
                .hint("Ctrl+N")
                .item("Open a project folder…", move |w, cx| {
                    that.update(cx, |a, cx| a.open_folder_dialog(w, cx)).ok();
                })
                .hint("Ctrl+Shift+N")
                .section()
                .item("Show every project's agents", all(false))
                .enabled(any_shut)
                .item("Hide every project's agents", all(true))
                .enabled(any_open)
        });
        self.open_menu(menu, at.into(), window, cx);
    }

    /// The focused project's folder (else the first project's).
    pub(super) fn project_folder(&self) -> Option<PathBuf> {
        self.focused.and_then(|id| self.agents().iter().find(|&a| a.id == id).cloned()).map(|a| a.project).or_else(|| self.projects().first().map(|p| p.path.clone()))
    }
}
