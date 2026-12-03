//! Finding things: a file, by meaning, past conversations, and code.

use super::*;

impl Agents {
    /// Ctrl+P: a file of the focused agent's project, found by name, shown in the files panel.
    pub(super) fn find_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.focused.and_then(|id| self.agents().iter().find(|&a| a.id == id).cloned()).map(|a| a.project) else {
            return self.show_toast("Focus an agent first: Ctrl+P finds in its project".into(), cx);
        };
        let picker = cx.new(|cx| Picker::new("Find a file", Vec::<crate::picker::Item>::new(), window, cx));
        let root = project.clone();
        cx.subscribe_in(&picker, window, move |a, _, Picked(path): &Picked, window, cx| {
            a.close_overlay(window, cx);
            let fg = Theme::of(cx).fg.to_rgb();
            let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
            let full = root.join(path);
            a.files.update(cx, |f, cx| f.show(&full, fg, cx));
            a.files_open = true;
            a.jobs_open = false;
            cx.notify();
        })
        .detach();
        // Every file loomd finds (up to 500), filtered as the user types.
        let (done, answer) = async_channel::bounded::<Vec<String>>(1);
        conn::command_then("loom window", "files_find", json!({ "project": project, "query": "", "limit": 500 }), move |result| {
            let files = result.and_then(|r| r["files"].as_array().cloned()).unwrap_or_default().iter().filter_map(|f| f.as_str().map(str::to_owned)).collect();
            let _ = done.try_send(files);
        });
        let weak = picker.downgrade();
        cx.spawn(async move |_, cx| {
            if let Ok(files) = answer.recv().await {
                weak.update(cx, |p, cx| p.extend(files.into_iter().map(|f| (f.clone(), f)).collect(), cx)).ok();
            }
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }

    /// Meaning search for the user, what loom_find answers agents: asked in words, searched by
    /// loomd (by meaning when Settings has it on for code, else by words), the places found
    /// picked from and opened at their line.
    pub(super) fn find_by_meaning(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.new(|cx| Picker::ask("Find code by meaning", "Describe what you're looking for, then Enter", window, cx));
        cx.subscribe_in(&picker, window, |a, _, Picked(query): &Picked, window, cx| {
            a.close_overlay(window, cx);
            a.search_code(query.clone(), window, cx);
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }

    /// Words asked for, then the past conversations of the sidebar's projects with a message
    /// holding them all (searched by loomd), the one picked resumed as the Board resumes one.
    pub(super) fn search_past(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.new(|cx| Picker::ask("Search past conversations", "Words said in it (yours or Claude's), then Enter", window, cx));
        cx.subscribe_in(&picker, window, |a, _, Picked(query): &Picked, window, cx| {
            a.close_overlay(window, cx);
            a.show_toast("Searching…".into(), cx);
            let (done, answer) = async_channel::bounded::<Result<Value, String>>(1);
            conn::command_result("loom window", "search_conversations", json!({ "query": query }), move |result| {
                let _ = done.try_send(result.map_err(|e| e.to_string()));
            });
            cx.spawn_in(window, async move |this, cx| {
                let Ok(result) = answer.recv().await else { return };
                this.update_in(cx, |a, window, cx| {
                    let found = match result {
                        Ok(answer) => answer["found"].as_array().cloned().unwrap_or_default(),
                        Err(err) => return a.show_error(err, cx),
                    };
                    if found.is_empty() {
                        return a.show_toast("No past conversation says all of those words.".into(), cx);
                    }
                    let projects = a.projects();
                    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
                    let resumes: Vec<Value> = found.iter().map(|f| json!({ "session": f["session"], "folder": f["folder"], "title": f["title"] })).collect();
                    // Each one's title, project and time as its heading, the words found under it.
                    let items = found
                        .iter()
                        .enumerate()
                        .map(|(i, f)| {
                            let folder = text(&f["folder"]);
                            let project = projects.iter().filter(|p| std::path::Path::new(&folder).starts_with(&p.path)).max_by_key(|p| p.path.as_os_str().len()).map_or_else(String::new, |p| p.name.clone());
                            let title = f["title"].as_str().unwrap_or("A past conversation");
                            let heading = format!("{title} · {project} · {}", loom_core::history::ago(&text(&f["updated"])));
                            crate::picker::Item::new(i.to_string(), text(&f["snippet"])).group(heading)
                        })
                        .collect();
                    let picker = cx.new(|cx| Picker::new("Past conversations, newest first", items, window, cx));
                    cx.subscribe_in(&picker, window, move |a, _, Picked(i): &Picked, window, cx| {
                        a.close_overlay(window, cx);
                        if let Some(params) = i.parse::<usize>().ok().and_then(|i| resumes.get(i)).cloned() {
                            a.run_then_focus("resume", params, window, cx);
                        }
                    })
                    .detach();
                    a.show_overlay(picker, window, cx);
                })
                .ok();
            })
            .detach();
        })
        .detach();
        self.show_overlay(picker, window, cx);
    }

    /// `query` searched for where the focused agent works (else its project).
    pub fn search_code(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.focused.and_then(|id| self.agents().iter().find(|&a| a.id == id).cloned()).map(|a| a.project) else {
            return self.show_toast("Focus an agent first: the search is in its project".into(), cx);
        };
        let focused = self.focused.map(|id| id.to_string());
        let cwd = self.feeds.agents.as_ref().and_then(|f| f.items().iter().find(|i| i["id"].as_str().map(str::to_owned) == focused).and_then(|i| i["cwd"].as_str().map(PathBuf::from)));
        let root = cwd.unwrap_or_else(|| project.clone());
        self.show_toast("Searching…".into(), cx);
        let (done, answer) = async_channel::bounded::<Result<Value, String>>(1);
        // loomd's index of the folder, the one agents' loom_find shares.
        conn::command_result("loom window", "find_code", json!({ "query": query, "root": root, "project": project, "limit": 20 }), move |result| {
            let _ = done.try_send(result.map_err(|e| e.to_string()));
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = answer.recv().await else { return };
            this.update_in(cx, |a, window, cx| {
                let found = match result {
                    Ok(answer) => answer["found"].as_array().cloned().unwrap_or_default(),
                    Err(err) => return a.show_error(err, cx),
                };
                if found.is_empty() {
                    return a.show_toast("Nothing found: try other words (what the code would call it).".into(), cx);
                }
                let text = |v: &Value| v.as_str().unwrap_or_default().trim().to_owned();
                let places: Vec<(PathBuf, usize)> = found.iter().map(|f| (root.join(text(&f["path"])), f["line"].as_u64().unwrap_or(1) as usize)).collect();
                let items = found.iter().enumerate().map(|(i, f)| (i.to_string(), format!("{}:{}  {}", text(&f["path"]), f["line"].as_u64().unwrap_or(1), text(&f["head"])))).collect();
                let picker = cx.new(|cx| Picker::new("Where it is, best first", items, window, cx));
                cx.subscribe_in(&picker, window, move |a, _, Picked(i): &Picked, window, cx| {
                    a.close_overlay(window, cx);
                    let Some((path, line)) = i.parse::<usize>().ok().and_then(|i| places.get(i)).cloned() else { return };
                    let fg = Theme::of(cx).fg.to_rgb();
                    let fg = [fg.r, fg.g, fg.b].map(|c| (c * 255.0).round() as u8);
                    a.files.update(cx, |f, cx| f.show_at(&path, line, fg, cx));
                    a.files_open = true;
                    a.jobs_open = false;
                    cx.notify();
                })
                .detach();
                a.show_overlay(picker, window, cx);
            })
            .ok();
        })
        .detach();
    }
}
