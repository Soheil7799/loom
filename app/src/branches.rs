//! Home's Branches: per sidebar project, each repo with something to say in one line (branch,
//! changes, commits not pushed or pulled), from loomd's `git_repos` (git read off its core's
//! thread). Asked only while Home shows: when it comes into view (or the project first does),
//! every minute, and 2 s after an agent's place moves (its files changed), for that agent's
//! project only. One question per
//! project at a time; an answer that comes after a newer question, or after 30 s, is dropped.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use gpui::{Context, FontWeight, Role, SharedString, div, prelude::*, px};
use loom_core::window::conn;
use loom_core::window::feed::SideAgent;
use loom_ui::fonts;
use loom_ui::theme::Theme;
use serde_json::{Value, json};

use crate::overview::Overview;

/// Quiet this long after an agent's place moved before its project's git is read.
const SETTLE: Duration = Duration::from_secs(2);
/// An answer not here by then: the project's git couldn't be read.
const ASK_TIMEOUT: Duration = Duration::from_secs(30);
/// Repos shown per project; the rest counted.
const SHOWN: usize = 5;

/// A repo's line, made when its answer came.
struct Row {
    id: SharedString,
    place: String,
    line: String,
    words: String,
}

/// A project's repos as last read: the lines worth showing and how many more; `failed`: git
/// couldn't be read (no lines kept from before).
struct Read {
    name: String,
    rows: Vec<Row>,
    more: usize,
    failed: bool,
}

#[derive(Default)]
pub struct Branches {
    /// The sidebar's projects (folder, name), in its order.
    projects: Vec<(String, String)>,
    read: HashMap<String, Read>,
    /// Each agent's project and place, as last seen.
    places: HashMap<u32, (String, String)>,
    /// Projects to ask once things settle, and whether that wait is under way.
    due: HashSet<String>,
    settling: bool,
    /// Projects asked and not answered yet; those to ask again once they are.
    asking: HashSet<String>,
    again: HashSet<String>,
    /// Each project's latest question (an older one's answer is dropped).
    asked: HashMap<String, u64>,
}

impl Branches {
    /// The agents and projects as loomd last said: removed projects dropped; with Home
    /// `shown`, the new ones asked at once and those whose agents' places moved after a moment.
    pub fn seen(&mut self, agents: &[SideAgent], projects: Vec<(String, String)>, shown: bool, cx: &mut Context<Overview>) {
        // (a project new here is asked at once: until it answers, Repos isn't known)
        let new: Vec<String> = projects.iter().filter(|(id, _)| !self.projects.iter().any(|(known, _)| known == id)).map(|(id, _)| id.clone()).collect();
        let mut moved: HashSet<String> = HashSet::new();
        let places: HashMap<u32, (String, String)> = agents.iter().map(|a| (a.id, (a.project.to_string_lossy().into_owned(), a.place.clone()))).collect();
        for (id, (project, place)) in &places {
            if self.places.get(id).is_none_or(|(_, before)| before != place) {
                moved.insert(project.clone());
            }
        }
        self.places = places;
        self.projects = projects;
        let known: HashSet<&String> = self.projects.iter().map(|(id, _)| id).collect();
        self.read.retain(|id, _| known.contains(id));
        moved.retain(|id| known.contains(id) && !new.contains(id));
        if shown {
            for id in new {
                self.ask(id, cx);
            }
        }
        if shown && !moved.is_empty() {
            self.due.extend(moved);
            self.settle(cx);
        }
    }

    /// Every project asked now (Home came into view, or a minute passed).
    pub fn ask_all(&mut self, cx: &mut Context<Overview>) {
        let ids: Vec<String> = self.projects.iter().map(|(id, _)| id.clone()).collect();
        for id in ids {
            self.ask(id, cx);
        }
    }

    /// The projects due asked once nothing moved for a moment.
    fn settle(&mut self, cx: &mut Context<Overview>) {
        if self.settling {
            return;
        }
        self.settling = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            this.update(cx, |o, cx| {
                o.branches.settling = false;
                for id in std::mem::take(&mut o.branches.due) {
                    o.branches.ask(id, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// `project`'s repos asked of loomd, unless a question is out already (then asked again
    /// once it is answered).
    fn ask(&mut self, project: String, cx: &mut Context<Overview>) {
        if !self.asking.insert(project.clone()) {
            self.again.insert(project);
            return;
        }
        let asked = self.asked.entry(project.clone()).or_default();
        *asked += 1;
        let asked = *asked;
        let (done, answer) = async_channel::bounded::<Option<Value>>(1);
        let late = done.clone();
        conn::command_result("loom window", "git_repos", json!({ "project": project }), move |result| {
            // (a timeout answered first: this one isn't waited for)
            let _ = done.try_send(result.ok());
        });
        let timeout = cx.background_executor().timer(ASK_TIMEOUT);
        cx.background_executor()
            .spawn(async move {
                timeout.await;
                let _ = late.try_send(None);
            })
            .detach();
        cx.spawn(async move |this, cx| {
            let found = answer.recv().await.ok().flatten();
            this.update(cx, |o, cx| o.branches.answered(project, asked, found, cx)).ok();
        })
        .detach();
    }

    fn answered(&mut self, project: String, asked: u64, found: Option<Value>, cx: &mut Context<Overview>) {
        if self.asked.get(&project) != Some(&asked) {
            return;
        }
        self.asking.remove(&project);
        if let Some((_, name)) = self.projects.iter().find(|(id, _)| *id == project) {
            self.read.insert(project.clone(), read(&project, name, found.as_ref()));
            cx.notify();
        }
        if self.again.remove(&project) {
            self.ask(project, cx);
        }
    }

    /// Whether every project's git has been read (or failed to be): until then, "every repo
    /// is clean" isn't known.
    pub fn known(&self) -> bool {
        self.projects.iter().all(|(id, _)| self.read.contains_key(id))
    }

    /// The section's rows, in the sidebar's order.
    pub fn rows(&self, theme: &Theme) -> Vec<gpui::AnyElement> {
        let mut rows = Vec::new();
        for (id, _) in &self.projects {
            let Some(read) = self.read.get(id) else { continue };
            if read.failed {
                rows.push(line(SharedString::from(format!("branch-{id}")), read.name.clone(), "couldn't read git".to_owned(), format!("{}: couldn't read git", read.name), theme));
            }
            for row in &read.rows {
                rows.push(line(row.id.clone(), row.place.clone(), row.line.clone(), format!("{}: {}", row.place, row.words), theme));
            }
            if read.more > 0 {
                let more = format!("and {} more", read.more);
                rows.push(line(SharedString::from(format!("branch-{id}-more")), read.name.clone(), more.clone(), format!("{}: {more}", read.name), theme));
            }
        }
        rows
    }
}

fn line(id: SharedString, place: String, said: String, label: String, theme: &Theme) -> gpui::AnyElement {
    div()
        .id(id)
        .role(Role::ListItem)
        .aria_label(label)
        .flex()
        .gap(px(8.))
        .min_w_0()
        .text_size(px(loom_ui::scale::TEXT_MD))
        .child(div().flex_shrink_0().max_w(px(260.)).truncate().child(place))
        .child(div().flex_1().min_w_0().truncate().font(fonts::font(fonts::MONO, FontWeight::NORMAL)).text_size(px(loom_ui::scale::TEXT_SM)).text_color(theme.quiet).child(said))
        .into_any_element()
}

/// `git_repos`' answer for `project` (None: it failed) as lines.
fn read(project: &str, name: &str, found: Option<&Value>) -> Read {
    let Some(found) = found else { return Read { name: name.to_owned(), rows: Vec::new(), more: 0, failed: true } };
    // loomd gives the repos' real paths: the project's own one is told by its real path too.
    let real = Path::new(project).canonicalize().unwrap_or_else(|_| project.into());
    let mut rows: Vec<Row> = found["repos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|repo| {
            let (line, words) = repo_line(repo)?;
            let path = repo["path"].as_str().unwrap_or_default();
            let place = if Path::new(path) == real { name.to_owned() } else { format!("{name} / {}", repo["name"].as_str().unwrap_or_default()) };
            Some(Row { id: SharedString::from(format!("branch-{project}-{path}")), place, line, words })
        })
        .collect();
    let more = rows.len().saturating_sub(SHOWN);
    rows.truncate(SHOWN);
    Read { name: name.to_owned(), rows, more, failed: false }
}

/// A repo of `git_repos` in a line, when it has something to say (changes, commits not pushed
/// or pulled, a branch other than main): ("main 3 changed ↑1", the same in words); None when not.
fn repo_line(repo: &Value) -> Option<(String, String)> {
    let count = |key: &str| repo[key].as_u64().unwrap_or(0) as u32;
    let (branch, changes, ahead, behind) = (repo["branch"].as_str().unwrap_or_default(), repo["changes"].as_array().map_or(0, Vec::len) as u32, count("ahead"), count("behind"));
    if changes == 0 && ahead == 0 && behind == 0 && matches!(branch, "main" | "master") {
        return None;
    }
    let mut line = branch.to_owned();
    let mut words = vec![format!("branch {branch}")];
    for (n, short, one, many) in [(changes, format!("{changes} changed"), "uncommitted change", "uncommitted changes"), (ahead, format!("↑{ahead}"), "commit not pushed", "commits not pushed"), (behind, format!("↓{behind}"), "commit not pulled", "commits not pulled")] {
        if n > 0 {
            line.push(' ');
            line.push_str(&short);
            words.push(format!("{n} {}", if n == 1 { one } else { many }));
        }
    }
    Some((line, words.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repo_line_says_only_what_is_worth_saying() {
        assert_eq!(repo_line(&json!({ "branch": "main", "ahead": 0, "behind": 0, "changes": [] })), None, "clean on main");
        let busy = json!({ "branch": "main", "ahead": 2, "behind": 0, "changes": [{ "code": " M", "file": "a.rs" }] });
        assert_eq!(repo_line(&busy), Some(("main 1 changed ↑2".to_owned(), "branch main, 1 uncommitted change, 2 commits not pushed".to_owned())));
        let feature = json!({ "branch": "t19", "ahead": 0, "behind": 1, "changes": [] });
        assert_eq!(repo_line(&feature), Some(("t19 ↓1".to_owned(), "branch t19, 1 commit not pulled".to_owned())));
    }

    #[test]
    fn repos_are_known_once_every_project_answered() {
        let mut branches = Branches { projects: vec![("/nowhere/a".into(), "a".into()), ("/nowhere/b".into(), "b".into())], ..Default::default() };
        assert!(!branches.known(), "nothing read yet: not known to be clean");
        branches.read.insert("/nowhere/a".into(), read("/nowhere/a", "a", Some(&json!({ "repos": [] }))));
        assert!(!branches.known());
        branches.read.insert("/nowhere/b".into(), read("/nowhere/b", "b", None));
        assert!(branches.known(), "a failure is an answer too");
    }

    #[test]
    fn a_project_shows_five_repos_then_counts_the_rest_and_a_failure_keeps_nothing() {
        let repos: Vec<Value> = (0..7).map(|i| json!({ "path": format!("/nowhere/p/r{i}"), "name": format!("r{i}"), "branch": "fix", "changes": [] })).collect();
        let read = read("/nowhere/p", "p", Some(&json!({ "repos": repos })));
        assert_eq!((read.rows.len(), read.more), (5, 2));
        assert_eq!((read.rows[0].place.as_str(), read.rows[0].id.as_ref()), ("p / r0", "branch-/nowhere/p-/nowhere/p/r0"));
        let failed = super::read("/nowhere/p", "p", None);
        assert!(failed.failed && failed.rows.is_empty());
    }
}
