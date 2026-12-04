//! The Files tool: the project's tree (its folders listed by loomd and watched, its keys,
//! its menu, new files and folders, renames, the trash, files dropped in).

use super::*;

/// What a name typed in the tree makes.
#[derive(Clone)]
pub(super) enum Naming {
    File(PathBuf),
    Folder(PathBuf),
    Rename(PathBuf),
}

impl Files {
    /// Files dropped into folder `dir` of the tree: moved if they come from the project,
    /// copied from anywhere else (off the window's thread); a name already there gets a
    /// number. The folder is listed again after.
    pub fn drop_into(&mut self, dir: PathBuf, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let root = self.project.clone().unwrap_or_default();
        let target = dir.clone();
        let work = cx.background_executor().spawn(async move {
            let mut failed = Vec::new();
            for path in paths {
                // Onto itself, or into a folder inside itself: nothing to do.
                if path.parent() == Some(target.as_path()) || target.starts_with(&path) {
                    continue;
                }
                let Some(name) = path.file_name() else { continue };
                let destination = loom_core::files::free_name(&target.join(name));
                let moved = !root.as_os_str().is_empty() && path.starts_with(&root);
                let result = if moved { std::fs::rename(&path, &destination) } else { loom_core::files::copy_all(&path, &destination) };
                if let Err(err) = result {
                    failed.push(format!("Could not {} {}: {err}", if moved { "move" } else { "copy" }, name.to_string_lossy()));
                }
            }
            failed
        });
        cx.spawn(async move |this, cx| {
            let failed = work.await;
            if let Some(first) = failed.first() {
                conn::tell_error(first);
            }
            this.update(cx, |f, cx| {
                // Listed again: every open folder (a move takes a file out of another), and
                // the one dropped into, opened.
                let mut folders: Vec<PathBuf> = f.open.keys().cloned().collect();
                if !folders.contains(&dir) {
                    folders.push(dir);
                }
                for folder in folders {
                    f.list_dir(folder, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Watches exactly the open folders (the watcher made the first time, its changes listed
    /// again a moment after they settle).
    pub(super) fn sync_watch(&mut self, cx: &mut Context<Self>) {
        use notify::Watcher;
        if self.watch.is_none() {
            let (sent, changed) = async_channel::unbounded::<PathBuf>();
            let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let Ok(event) = event else { return };
                // Only what changes a listing: made, removed, renamed (not reads or writes).
                if matches!(event.kind, notify::EventKind::Create(_) | notify::EventKind::Remove(_) | notify::EventKind::Modify(notify::event::ModifyKind::Name(_))) {
                    for path in event.paths {
                        // The folder it is in, and itself (a watched folder removed: watched
                        // again if it comes back).
                        if let Some(parent) = path.parent() {
                            let _ = sent.try_send(parent.to_path_buf());
                        }
                        let _ = sent.try_send(path);
                    }
                }
            });
            let Ok(watcher) = watcher else { return };
            self.watch = Some((watcher, Default::default()));
            cx.spawn(async move |this, cx| {
                while let Ok(first) = changed.recv().await {
                    // A burst (a build, a checkout) settles first: listed once it has been quiet
                    // 300 ms (at most 2 s after it began), each folder once.
                    let mut dirs = std::collections::HashSet::from([first]);
                    let began = std::time::Instant::now();
                    loop {
                        cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                        let mut came = false;
                        while let Ok(more) = changed.try_recv() {
                            dirs.insert(more);
                            came = true;
                        }
                        if !came || began.elapsed() >= std::time::Duration::from_secs(2) {
                            break;
                        }
                    }
                    let alive = this.update(cx, |f, cx| {
                        // Watched again below (a folder removed and made again lost its watch).
                        if let Some((_, watched)) = f.watch.as_mut() {
                            watched.retain(|w| !dirs.contains(w));
                        }
                        let open: Vec<PathBuf> = dirs.iter().filter(|d| f.open.contains_key(*d)).cloned().collect();
                        for dir in open {
                            f.list_dir(dir, cx);
                        }
                        f.sync_watch(cx);
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        let Some((watcher, watched)) = self.watch.as_mut() else { return };
        let open: std::collections::HashSet<PathBuf> = self.open.keys().cloned().collect();
        for gone in watched.difference(&open).cloned().collect::<Vec<_>>() {
            let _ = watcher.unwatch(&gone);
            watched.remove(&gone);
        }
        for new in open.difference(watched).cloned().collect::<Vec<_>>() {
            if watcher.watch(&new, notify::RecursiveMode::NonRecursive).is_ok() {
                watched.insert(new);
            }
        }
    }

    /// Opens folder `dir` in the tree (its entries asked of loomd), or closes it.
    pub(super) fn toggle_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        // Both: a folder open and being listed again (a refresh) is closed for good.
        let (was_open, was_listing) = (self.open.remove(&dir).is_some(), self.listing.remove(&dir).is_some());
        if was_open || was_listing {
            self.tree_cache.take();
            self.sync_watch(cx);
            return cx.notify();
        }
        self.list_dir(dir, cx);
    }

    /// Folder `dir`'s entries asked of loomd, put in the tree when they come (an open folder
    /// keeps its old ones until then).
    pub(super) fn list_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.listed += 1;
        let number = self.listed;
        self.listing.insert(dir.clone(), number);
        let this = cx.entity().downgrade();
        // None when loomd couldn't list it: the folder keeps what it showed.
        let (done, answer) = async_channel::bounded::<Option<Vec<(String, PathBuf, bool)>>>(1);
        conn::command_then("loom window", "files_list", json!({ "folder": dir }), move |result| {
            let entries = result.and_then(|r| r["entries"].as_array().cloned()).map(|entries| {
                entries
                    .iter()
                    .filter_map(|e| Some((e["name"].as_str()?.to_owned(), PathBuf::from(e["path"].as_str()?), e["dir"].as_bool().unwrap_or(false))))
                    .collect()
            });
            let _ = done.try_send(entries);
        });
        cx.spawn(async move |_, cx| {
            if let Ok(entries) = answer.recv().await {
                this.update(cx, |f, cx| {
                    // Still wanted (not closed meanwhile, nor the project changed), and the
                    // newest listing of it.
                    if f.listing.get(&dir) != Some(&number) {
                        return;
                    }
                    f.listing.remove(&dir);
                    if let Some(entries) = entries {
                        f.open.insert(dir, entries);
                        f.tree_cache.take();
                        f.sync_watch(cx);
                    }
                    f.scroll_to_revealed();
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// The tree's rows below `dir`, depth first, `depth` deep (opened folders only).
    fn tree_rows(&self, dir: &Path, depth: usize, out: &mut Vec<(usize, String, PathBuf, bool)>) {
        for (name, path, is_dir) in self.open.get(dir).into_iter().flatten() {
            out.push((depth, name.clone(), path.clone(), *is_dir));
            // (drawn as a virtualized list: the cap only guards against a runaway tree)
            if *is_dir && out.len() < 100_000 {
                self.tree_rows(path, depth + 1, out);
            }
        }
    }

    /// Every row of the tree as shown.
    fn rows(&self) -> std::rc::Rc<Vec<TreeRow>> {
        self.tree().0
    }

    /// The tree's rows and open folders, made again only after `open` changed.
    fn tree(&self) -> Tree {
        self.tree_cache
            .borrow_mut()
            .get_or_insert_with(|| {
                let mut rows = Vec::new();
                if let Some(root) = &self.project {
                    self.tree_rows(root, 0, &mut rows);
                }
                (std::rc::Rc::new(rows), std::rc::Rc::new(self.open.keys().cloned().collect()))
            })
            .clone()
    }

    /// The row `by` rows from the selected one selected (the first, if none is).
    fn tree_step(&mut self, by: isize, cx: &mut Context<Self>) {
        let rows = self.rows();
        if rows.is_empty() {
            return;
        }
        let at = self.tree_sel.as_ref().and_then(|s| rows.iter().position(|r| &r.2 == s));
        let next = at.map_or(0, |i| (i as isize + by).clamp(0, rows.len() as isize - 1) as usize);
        self.tree_sel = Some(rows[next].2.clone());
        self.tree_scroll.scroll_to_item(next, gpui::ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Selects `path` in the tree, its folders opened (asked of loomd if they aren't), and
    /// scrolls to it once it is there. As gpui-base's tree reveal does.
    pub(super) fn reveal(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(root) = self.project.clone() else { return };
        let Ok(inside) = path.strip_prefix(&root) else { return };
        let mut folder = root;
        // The root too: a tree with its top closed has nowhere to show it.
        let parts = std::iter::once(None).chain(inside.parent().into_iter().flat_map(Path::components).map(Some));
        for part in parts {
            if let Some(part) = part {
                folder.push(part);
            }
            if !self.open.contains_key(&folder) && !self.listing.contains_key(&folder) {
                self.list_dir(folder.clone(), cx);
            }
        }
        self.tree_sel = Some(path.to_owned());
        self.revealing = Some(path.to_owned());
        self.scroll_to_revealed();
    }

    /// The file being revealed scrolled to, once its row exists.
    fn scroll_to_revealed(&mut self) {
        let Some(path) = &self.revealing else { return };
        if let Some(at) = self.rows().iter().position(|r| &r.2 == path) {
            self.tree_scroll.scroll_to_item(at, gpui::ScrollStrategy::Center);
            self.revealing = None;
        } else if self.listing.is_empty() {
            // Every folder listed and it isn't there (gone, or a listing failed): let it go,
            // rather than jump to it later.
            self.revealing = None;
        }
    }

    fn selected_row(&self) -> Option<(usize, String, PathBuf, bool)> {
        let sel = self.tree_sel.as_ref()?;
        self.rows().iter().find(|r| &r.2 == sel).cloned()
    }

    /// The folder new files go into: the selected one, the selected file's, else the root.
    fn target_dir(&self) -> Option<PathBuf> {
        match self.selected_row() {
            Some((_, _, path, true)) => Some(path),
            Some((_, _, path, false)) => path.parent().map(Path::to_owned),
            None => self.project.clone(),
        }
    }

    /// A name asked for, in the tree: a new file or folder, or a new name.
    /// `path` selected in the tree (its tab shown), without opening it.
    pub fn reveal_in_tree(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.pick_tab(Tab::Files, cx);
        self.reveal(path, cx);
    }

    /// The entry selected in the tree, and whether it is a folder.
    pub fn selected(&self) -> Option<(PathBuf, bool)> {
        self.selected_row().map(|(_, _, path, dir)| (path, dir))
    }

    /// The palette's `verb` on the selected entry, as its menu does it.
    pub fn act_on_selected(&mut self, verb: &str, fg: [u8; 3], window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, dir)) = self.selected() else { return };
        match verb {
            "open" if dir => self.toggle_dir(path, cx),
            "open" => self.show(&path, fg, cx),
            "edit" => cx.emit(EditFile(path)),
            "app" => cx.open_with_system(&path),
            "reveal" => cx.reveal_path(&path),
            "mention" => cx.emit(Mention(path)),
            "copy" => cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.display().to_string())),
            "copy-rel" => {
                if let Some(rel) = self.project.as_ref().and_then(|root| path.strip_prefix(root).ok()) {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(rel.display().to_string()));
                }
            }
            "rename" => self.ask_name(Naming::Rename(path), window, cx),
            "trash" => self.confirm_trash(window, cx),
            _ => {}
        }
    }

    /// A new file (or `folder`) in the selected folder, its name asked (the palette's).
    pub fn new_entry(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dir) = self.target_dir() {
            self.ask_name(if folder { Naming::Folder(dir) } else { Naming::File(dir) }, window, cx);
        }
    }

    fn ask_name(&mut self, naming: Naming, window: &mut Window, cx: &mut Context<Self>) {
        let (label, start) = match &naming {
            Naming::File(_) => ("New file's name", String::new()),
            Naming::Folder(_) => ("New folder's name", String::new()),
            Naming::Rename(path) => ("New name", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
        };
        let input = crate::field::new(label, format!("{label}, then Enter"), cx);
        input.update(cx, |i, cx| i.set_text(&start, cx));
        let what = naming.clone();
        cx.subscribe_in(&input, window, move |f, _, e: &InputEvent, window, cx| {
            let InputEvent::Submit(name) = e else { return };
            f.named(what.clone(), name.trim(), cx);
            f.tree_focus.focus(window, cx);
        })
        .detach();
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.naming = Some((naming, input));
        cx.notify();
    }

    /// `name` given: the file or folder made, or the entry renamed; its folder listed again.
    fn named(&mut self, naming: Naming, name: &str, cx: &mut Context<Self>) {
        self.naming = None;
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            conn::tell("A name, without '/'.");
            return cx.notify();
        }
        let (result, dir, made) = match &naming {
            Naming::File(dir) => (std::fs::File::create_new(dir.join(name)).map(|_| ()), dir.clone(), dir.join(name)),
            Naming::Folder(dir) => (std::fs::create_dir(dir.join(name)), dir.clone(), dir.join(name)),
            Naming::Rename(path) => {
                let dir = path.parent().map(Path::to_owned).unwrap_or_default();
                let to = dir.join(name);
                let result = if to.exists() { Err(std::io::Error::other("that name is taken")) } else { std::fs::rename(path, &to) };
                (result, dir, to)
            }
        };
        match result {
            Ok(()) => {
                self.tree_sel = Some(made);
                self.list_dir(dir, cx);
                self.read_status(cx);
            }
            Err(err) => conn::tell_error(&format!("Not done: {err}")),
        }
        cx.notify();
    }

    /// A tree row's right-click menu (the row selected first).
    fn row_menu(&mut self, path: PathBuf, is_dir: bool, at: gpui::Point<gpui::Pixels>, fg: [u8; 3], window: &mut Window, cx: &mut Context<Self>) {
        self.tree_sel = Some(path.clone());
        let this = cx.entity().downgrade();
        let in_project = self.project.as_ref().and_then(|root| path.strip_prefix(root).ok()).map(|p| p.display().to_string());
        let (p1, p2, p3, p4, p5, p6) = (path.clone(), path.clone(), path.clone(), path.clone(), path.clone(), path.display().to_string());
        let open = is_dir && self.open.contains_key(&path);
        let menu = cx.new(|cx| {
            let menu = loom_ui::menu::Menu::new(format!("{}'s menu", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()), window, cx);
            let menu = if is_dir {
                menu.item(if open { "Fold" } else { "Unfold" }, loom_ui::menu::on(&this, move |f, _, cx| f.toggle_dir(p1.clone(), cx)))
                    .section()
                    .item("Open in the file manager", move |_, cx| cx.open_with_system(&p2))
            } else {
                let edit = p1.clone();
                menu.item("Open", loom_ui::menu::on(&this, move |f, _, cx| f.show(&p1, fg, cx)))
                    .item("Edit", loom_ui::menu::on(&this, move |_, _, cx| cx.emit(EditFile(edit.clone()))))
                    .item("Open in its app", move |_, cx| cx.open_with_system(&p2))
                    .section()
                    .item("Show in the file manager", move |_, cx| cx.reveal_path(&p3))
            };
            let menu = menu.item("Mention in the chat", loom_ui::menu::on(&this, move |_, _, cx| cx.emit(Mention(p4.clone()))));
            let menu = menu.section().item("Copy its path", move |_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(p6.clone())));
            let menu = match in_project {
                Some(rel) => menu.item("Copy its path in the project", move |_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(rel.clone()))),
                None => menu,
            };
            menu.section()
                .item("Rename…", loom_ui::menu::on(&this, move |f, w, cx| f.ask_name(Naming::Rename(p5.clone()), w, cx)))
                .hint("F2")
                .item("Move to the trash", loom_ui::menu::on(&this, |f, w, cx| f.confirm_trash(w, cx)))
                .hint("Delete")
                .danger()
        });
        loom_ui::menu::show(self, |v| &mut v.menu, menu, at, window, cx, |v, window, cx| {
            v.tree_focus.focus(window, cx);
        });
    }

    /// The selected entry to the desktop's trash, asked first.
    fn confirm_trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, name, path, _)) = self.selected_row() else { return };
        let this = cx.entity().downgrade();
        let dialog = cx.new(|cx| {
            loom_ui::dialog::Dialog::new(format!("Move {name} to the trash?"), "It can be restored from the trash in your file manager.", cx)
                .button("Keep it", |_, _| {}, cx)
                .button("Move to the trash", move |_, cx| {
                    let trash = loom_core::paths::data_dir().join("Trash");
                    match loom_core::files::to_desktop_trash(&trash, &path) {
                        Ok(_) => {
                            this.update(cx, |f, cx| {
                                if let Some(dir) = path.parent() {
                                    f.list_dir(dir.to_owned(), cx);
                                }
                                f.tree_sel = None;
                                f.read_status(cx);
                            })
                            .ok();
                        }
                        Err(err) => conn::tell_error(&format!("Not moved to the trash: {err}")),
                    }
                }, cx)
        });
        cx.subscribe(&dialog, |f, _, _: &gpui::DismissEvent, cx| {
            f.confirming = None;
            cx.notify();
        })
        .detach();
        dialog.update(cx, |d, cx| d.focus_first(window, cx));
        self.confirming = Some(dialog);
        cx.notify();
    }

    /// The project's tree, its New file and New folder buttons over it; a file opened from it
    /// read below.
    pub(super) fn files_tab(&mut self, theme: &Theme, fg: [u8; 3], cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(root) = self.project.clone() else { return empty("Open an agent: its project's files show here.", theme) };
        let this = cx.entity().downgrade();
        let (new_file, new_folder) = (this.clone(), this.clone());
        let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let header = header_row(theme)
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(icon_button("new-file", "New file (in the selected folder)", crate::icons::FILE_PLUS, theme, cx, move |window, cx| {
                new_file.update(cx, |f, cx| if let Some(dir) = f.target_dir() { f.ask_name(Naming::File(dir), window, cx) }).ok();
            }))
            .child(icon_button("new-folder", "New folder (in the selected folder)", crate::icons::FOLDER_PLUS, theme, cx, move |window, cx| {
                new_folder.update(cx, |f, cx| if let Some(dir) = f.target_dir() { f.ask_name(Naming::Folder(dir), window, cx) }).ok();
            }));
        let (rows, open_dirs) = self.tree();
        let (sel, status) = (self.tree_sel.clone(), self.status.clone());
        const ROW: f32 = 24.;
        let count = rows.len();
        let drop_bg = theme.accent.opacity(0.14);
        let tree = loom_ui::focus::ring(div(), theme)
            .id("tree")
            .role(Role::Tree)
            .aria_label("Project files")
            .aria_description("Arrows move, Enter opens, F2 renames, Delete moves to the trash")
            .key_context("FileTree")
            .track_focus(&self.tree_focus)
            .tab_index(0)
            .on_action(cx.listener(|f, _: &TreeUp, _, cx| f.tree_step(-1, cx)))
            .on_action(cx.listener(|f, _: &TreeDown, _, cx| f.tree_step(1, cx)))
            .on_action(cx.listener(|f, _: &TreeIn, _, cx| {
                if let Some((_, _, path, true)) = f.selected_row()
                    && !f.open.contains_key(&path)
                {
                    f.toggle_dir(path, cx);
                }
            }))
            .on_action(cx.listener(|f, _: &TreeOut, _, cx| match f.selected_row() {
                Some((_, _, path, true)) if f.open.contains_key(&path) => f.toggle_dir(path, cx),
                // To the parent folder; at the top level the selection stays.
                Some((_, _, path, _)) => {
                    if let Some(parent) = path.parent().filter(|p| Some(*p) != f.project.as_deref()) {
                        f.tree_sel = Some(parent.to_owned());
                        f.tree_step(0, cx);
                    }
                }
                None => {}
            }))
            .on_action(cx.listener(move |f, _: &TreeOpen, _, cx| match f.selected_row() {
                Some((_, _, path, true)) => f.toggle_dir(path, cx),
                Some((_, _, path, false)) => f.show(&path, fg, cx),
                None => {}
            }))
            .on_action(cx.listener(|f, _: &TreeRename, window, cx| {
                if let Some((_, _, path, _)) = f.selected_row() {
                    f.ask_name(Naming::Rename(path), window, cx);
                }
            }))
            .on_action(cx.listener(|f, _: &TreeTrash, window, cx| f.confirm_trash(window, cx)))
            // Files from a file manager dropped on the tree: into the project's folder (a folder's row takes them itself).
            .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.bg(drop_bg))
            .on_drop(cx.listener(move |f, paths: &gpui::ExternalPaths, _, cx| f.drop_into(root.clone(), paths.paths().to_vec(), cx)))
            .mx(px(4.))
            .rounded(px(8.))
            .flex_1()
            .min_h_0()
            .relative()
            .child(
                // Only the rows in view are drawn: a tree of any size.
                uniform_list("tree-rows", count, move |range, _, cx| {
                    let theme = Theme::of(cx);
                    range
                        .map(|i| {
                            let (depth, name, path, is_dir) = rows[i].clone();
                            let open = is_dir && open_dirs.contains(&path);
                            let selected = sel.as_ref() == Some(&path);
                            let colour = match status.get(&path) {
                                Some('A') => theme.ok,
                                Some('D') | Some('U') => theme.err,
                                Some(_) => theme.wait,
                                None => theme.fg,
                            };
                            let (click, into, this, drop_this) = (path.clone(), path.clone(), this.clone(), this.clone());
                            let (menu_path, menu_this) = (path.clone(), this.clone());
                            div()
                                .id(SharedString::from(format!("tree-{}", path.display())))
                                .role(Role::TreeItem)
                                .aria_label(format!("{name}{}", match status.get(&path) { Some('A') => ", new", Some('D') => ", deleted", Some(_) => ", changed", None => "" }))
                                .aria_selected(selected)
                                .when(selected, |d| d.aria_active_descendant())
                                .aria_level(depth + 1)
                                .when(is_dir, |d| d.aria_expanded(open))
                                .w_full()
                                .h(px(ROW))
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .pl(px(6. + depth as f32 * 16.))
                                .pr(px(8.))
                                .rounded(px(6.))
                                .text_size(px(13.))
                                .text_color(colour)
                                .cursor_pointer()
                                .when(selected, |d| d.bg(theme.selected()))
                                .when(!selected, |d| d.hover(|d| d.bg(theme.fg.opacity(0.06))))
                                .on_mouse_down(gpui::MouseButton::Right, move |e: &gpui::MouseDownEvent, window, cx| {
                                    menu_this.update(cx, |f, cx| f.row_menu(menu_path.clone(), is_dir, e.position, fg, window, cx)).ok();
                                })
                                .on_click(move |_, window, cx| {
                                    this.update(cx, |f, cx| {
                                        f.tree_sel = Some(click.clone());
                                        f.tree_focus.focus(window, cx);
                                        if is_dir { f.toggle_dir(click.clone(), cx) } else { f.show(&click, fg, cx) }
                                    })
                                    .ok();
                                })
                                .when(is_dir, |d| {
                                    d.drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.bg(theme.accent.opacity(0.14))).on_drop(move |paths: &gpui::ExternalPaths, _, cx| {
                                        drop_this.update(cx, |f, cx| f.drop_into(into.clone(), paths.paths().to_vec(), cx)).ok();
                                        cx.stop_propagation();
                                    })
                                })
                                .child(div().w(px(12.)).flex_shrink_0().when(is_dir, |d| d.child(crate::icons::icon(if open { crate::icons::CHEVRON_DOWN } else { crate::icons::CHEVRON_RIGHT }, theme.quiet, 12.))))
                                .child(crate::icons::file_icon(&path, is_dir, 14.))
                                .child(div().min_w_0().truncate().child(name))
                        })
                        .collect()
                })
                .track_scroll(&self.tree_scroll)
                .size_full(),
            )
            // Over the list (after it), so its thumb can be taken.
            .child(libnevis::scrollbar::vertical("tree-bar", &self.tree_scroll).color(Theme::of(cx).fg));
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .children(self.naming.as_ref().map(|(_, input)| {
                div()
                    .key_context("TreeName")
                    .on_action(cx.listener(|f, _: &TreeCancel, window, cx| {
                        f.naming = None;
                        // The keys back to the tree (the box they were in is gone).
                        f.tree_focus.focus(window, cx);
                        cx.notify();
                    }))
                    .px(px(8.))
                    .pb(px(4.))
                    .child(input.clone())
            }))
            .child(tree)
            .into_any_element()
    }
}
