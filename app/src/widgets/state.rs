//! The panel's model, apart from drawing: what each box holds and says in its header, built
//! once per change of the lists; which boxes are folded (for this session only) and which show
//! all their rows; what arrived since last looked.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use loom_core::agent::Status;
use loom_core::window::feed::SideAgent;
use serde_json::Value;

/// A widget's box. Decisions and Other agents are the project's (by its print), Todo and Made
/// an agent's: a box's content never changes with the focus alone, so a switch lights no dot.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Kind {
    YourMove,
    Decisions(u64),
    Todo(u32),
    Made(u32),
    Others(u64),
}

impl Kind {
    /// Its place in the panel: fixed, never by activity (boxes that jump are lost).
    pub fn rank(self) -> u8 {
        match self {
            Kind::YourMove => 0,
            Kind::Decisions(_) => 1,
            Kind::Todo(_) => 2,
            Kind::Made(_) => 3,
            Kind::Others(_) => 4,
        }
    }

    /// Your move never folds: what only the user can do stays in sight.
    pub fn folds(self) -> bool {
        self != Kind::YourMove
    }

    /// Its name in element ids (one box of each kind shows at a time).
    pub fn key(self) -> &'static str {
        match self {
            Kind::YourMove => "your-move",
            Kind::Decisions(_) => "decisions",
            Kind::Todo(_) => "todo",
            Kind::Made(_) => "made",
            Kind::Others(_) => "others",
        }
    }
}

/// The folded boxes, each with its content's print when folded (a new print: something new
/// since, the header's dot), and the boxes showing all their rows. Never saved: a fold kept
/// for days buries work.
#[derive(Default)]
pub(super) struct Folds {
    folded: HashMap<Kind, u64>,
    more: HashSet<Kind>,
}

impl Folds {
    pub fn folded(&self, kind: Kind) -> bool {
        self.folded.contains_key(&kind)
    }

    pub fn fold(&mut self, kind: Kind, print: u64) {
        if kind.folds() {
            self.folded.entry(kind).or_insert(print);
        }
    }

    pub fn unfold(&mut self, kind: Kind) {
        self.folded.remove(&kind);
    }

    pub fn toggle(&mut self, kind: Kind, print: u64) {
        if self.folded(kind) { self.unfold(kind) } else { self.fold(kind, print) }
    }

    pub fn unfold_all(&mut self) {
        self.folded.clear();
    }

    /// Something changed in a folded box since it was folded.
    pub fn news(&self, kind: Kind, print: u64) -> bool {
        self.folded.get(&kind).is_some_and(|&then| then != print)
    }

    /// The box shows every row (its "Show N more" pressed).
    pub fn more(&self, kind: Kind) -> bool {
        self.more.contains(&kind)
    }

    pub fn toggle_more(&mut self, kind: Kind) {
        if !self.more.remove(&kind) {
            self.more.insert(kind);
        }
    }
}

/// The lists the panel is built from. A list not synced yet is None (nothing in it is new).
pub(super) struct Lists<'a> {
    /// The project's agents, the focused one first.
    pub agents: &'a [SideAgent],
    pub focused: Option<u32>,
    pub project: Option<&'a str>,
    pub moves: Option<&'a [Value]>,
    pub decisions: Option<&'a [Value]>,
    pub made: Option<&'a [Value]>,
    /// Each agent's todo, by its id.
    pub todos: &'a HashMap<u32, Value>,
}

/// A box's header: its name, a live summary, and its count on the right.
pub(super) struct Head {
    pub title: &'static str,
    pub summary: String,
    pub count: String,
}

/// A box shown: its kind, header, and its content's print.
pub(super) struct Shown {
    pub kind: Kind,
    pub head: Head,
    pub print: u64,
}

/// What the panel shows, in its fixed order.
#[derive(Default)]
pub(super) struct Model {
    pub shown: Vec<Shown>,
    /// Every agent's open asks (agent id, title, asks), the focused agent's first.
    pub asks: Vec<(u32, String, Vec<Value>)>,
    /// The project's decisions, the newest first.
    pub decisions: Vec<Value>,
    pub todo: Option<(u32, Value)>,
    /// The focused agent's made files, the newest first.
    pub made: Vec<Value>,
    /// The other agents, with their todos.
    pub others: Vec<(SideAgent, Option<Value>)>,
}

/// The panel's boxes from the lists.
pub(super) fn build(l: &Lists) -> Model {
    let mut m = Model::default();
    let project = print(&l.project);
    // Your move: one pass, the asks by agent.
    let mut by_agent: HashMap<&str, Vec<&Value>> = HashMap::new();
    for ask in l.moves.unwrap_or_default().iter().filter(|m| m["done"] != true) {
        by_agent.entry(ask["agent"].as_str().unwrap_or_default()).or_default().push(ask);
    }
    for a in l.agents {
        if let Some(asks) = by_agent.get(a.id.to_string().as_str()) {
            m.asks.push((a.id, a.title.clone(), asks.iter().map(|&v| v.clone()).collect()));
        }
    }
    let open: usize = m.asks.iter().map(|(_, _, a)| a.len()).sum();
    if open > 0 {
        let asks = m.asks.iter().flat_map(|(_, _, a)| a);
        let summary = total_eta(asks.clone().filter_map(|a| a["eta"].as_str())).unwrap_or_default();
        let ids: Vec<&str> = asks.filter_map(|a| a["id"].as_str()).collect();
        m.shown.push(Shown { kind: Kind::YourMove, head: Head { title: "Your move", summary, count: format!("{open} open") }, print: print(&ids) });
    }
    // Decisions: the project's.
    m.decisions = l.decisions.unwrap_or_default().iter().filter(|d| l.project.is_some() && d["project"].as_str() == l.project).cloned().collect();
    if !m.decisions.is_empty() {
        let proposed: Vec<&Value> = m.decisions.iter().filter(|d| d["state"] != "confirmed").collect();
        let confirmed = m.decisions.len() - proposed.len();
        let (summary, count) = match proposed.first() {
            Some(d) => (d["what"].as_str().unwrap_or_default().to_owned(), format!("{} to confirm", proposed.len())),
            None => (String::new(), format!("{confirmed} confirmed")),
        };
        let content = print(&m.decisions.iter().map(|d| (d["id"].as_str(), d["state"].as_str())).collect::<Vec<_>>());
        m.shown.push(Shown { kind: Kind::Decisions(project), head: Head { title: "Decisions", summary, count }, print: content });
    }
    let focused = l.focused.filter(|id| l.agents.iter().any(|a| a.id == *id));
    // Todo: the focused agent's.
    if let Some((id, todo)) = focused.and_then(|id| Some((id, l.todos.get(&id)?.clone()))) {
        let (count, summary) = todo_head(&todo);
        m.shown.push(Shown { kind: Kind::Todo(id), head: Head { title: "Todo", summary, count }, print: print(&todo.to_string()) });
        m.todo = Some((id, todo));
    }
    // Made: the focused agent's.
    if let Some(id) = focused {
        let id_text = id.to_string();
        m.made = l.made.unwrap_or_default().iter().filter(|i| i["agent"].as_str() == Some(id_text.as_str())).rev().cloned().collect();
        if !m.made.is_empty() {
            let newest = m.made.first().and_then(|i| std::path::Path::new(i["path"].as_str()?).file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
            let ids: Vec<&str> = m.made.iter().filter_map(|i| i["id"].as_str()).collect();
            m.shown.push(Shown { kind: Kind::Made(id), head: Head { title: "Made", summary: newest, count: count(m.made.len(), "file", "files") }, print: print(&ids) });
        }
    }
    // Other agents. (its print over every agent's todo: the same whichever is in front)
    m.others = l.agents.iter().filter(|a| Some(a.id) != focused).map(|a| (a.clone(), l.todos.get(&a.id).cloned())).collect();
    if !m.others.is_empty() {
        let working = m.others.iter().filter(|(a, _)| matches!(a.status, Status::Working | Status::Starting)).count();
        let summary = if working > 0 { format!("{working} working") } else { String::new() };
        // (by id: the agents' order moves with the focus and their use)
        let mut todos: Vec<(u32, Option<String>)> = l.agents.iter().map(|a| (a.id, l.todos.get(&a.id).map(Value::to_string))).collect();
        todos.sort();
        let content = print(&todos);
        m.shown.push(Shown { kind: Kind::Others(project), head: Head { title: "Other agents", summary, count: count(m.others.len(), "agent", "agents") }, print: content });
    }
    m.shown.sort_by_key(|s| s.kind.rank());
    m
}

/// The ids of a list's items as last seen: none until the list first came (what was there
/// then is not new).
#[derive(Default)]
pub(super) struct Seen(Option<HashSet<String>>);

impl Seen {
    /// The ids in `now` not seen before (None: the list hasn't come yet).
    pub fn news(&mut self, now: Option<Vec<String>>) -> Vec<String> {
        let Some(now) = now else { return Vec::new() };
        let new = match &self.0 {
            Some(known) => now.iter().filter(|id| !known.contains(*id)).cloned().collect(),
            None => Vec::new(),
        };
        self.0 = Some(now.into_iter().collect());
        new
    }
}

/// What came since last looked.
#[derive(Default, Debug)]
pub(super) struct News {
    /// The new rows' ids (asks, proposed decisions, files): they fade in.
    pub fresh: Vec<String>,
    /// A decision of the project in front was proposed: its box reopens.
    pub reopen_decisions: bool,
    /// What a screen reader hears: "Your move: 1 new from Ada".
    pub said: Option<String>,
}

/// The asks, proposed decisions and made files seen so far.
#[derive(Default)]
pub(super) struct Watch {
    moves: Seen,
    proposed: Seen,
    made: Seen,
}

impl Watch {
    pub fn take(&mut self, l: &Lists) -> News {
        let ids = |list: Option<&[Value]>, keep: fn(&Value) -> bool| list.map(|items| items.iter().filter(|i| keep(i)).filter_map(|i| i["id"].as_str().map(str::to_owned)).collect::<Vec<_>>());
        let new_moves = self.moves.news(ids(l.moves, |m| m["done"] != true));
        let new_proposed = self.proposed.news(ids(l.decisions, |d| d["state"] != "confirmed"));
        let new_made = self.made.news(ids(l.made, |_| true));
        // How many new by agent, the project's own only.
        let by = |list: Option<&[Value]>, new: &[String], agent: &dyn Fn(&Value) -> Option<String>| {
            let mut by: Vec<(String, usize)> = Vec::new();
            for name in list.unwrap_or_default().iter().filter(|i| i["id"].as_str().is_some_and(|id| new.iter().any(|n| n == id))).filter_map(agent) {
                match by.iter_mut().find(|(n, _)| *n == name) {
                    Some((_, count)) => *count += 1,
                    None => by.push((name, 1)),
                }
            }
            by
        };
        let moves_by = by(l.moves, &new_moves, &|m| l.agents.iter().find(|a| m["agent"].as_str() == Some(a.id.to_string().as_str())).map(|a| a.title.clone()));
        let decisions_by = by(l.decisions, &new_proposed, &|d| l.project.filter(|p| d["project"].as_str() == Some(*p)).map(|_| d["agent"].as_str().unwrap_or("an agent").to_owned()));
        let said: Vec<String> = [announcement("Your move", &moves_by), announcement("Decisions", &decisions_by)].into_iter().flatten().collect();
        News { fresh: [new_moves, new_proposed, new_made].concat(), reopen_decisions: !decisions_by.is_empty(), said: (!said.is_empty()).then(|| said.join("; ")) }
    }
}

/// A box's content, as a number that changes when it does.
pub(super) fn print(content: &impl Hash) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    content.hash(&mut hasher);
    hasher.finish()
}

/// Your move's rows: how many of each agent's asks show (`cap` in all, every one with `all`),
/// and how many wait behind "Show N more".
pub(super) fn cap_asks(sizes: &[usize], cap: usize, all: bool) -> (Vec<usize>, usize) {
    let mut left = if all { usize::MAX } else { cap };
    let shown: Vec<usize> = sizes
        .iter()
        .map(|&n| {
            let take = n.min(left);
            left -= take;
            take
        })
        .collect();
    let hidden = sizes.iter().sum::<usize>() - shown.iter().sum::<usize>();
    (shown, hidden)
}

/// How many of `len` rows show (`cap` until all are asked for), and how many wait behind
/// "Show N more".
pub(super) fn capped(len: usize, cap: usize, all: bool) -> (usize, usize) {
    if all || len <= cap { (len, 0) } else { (cap, len - cap) }
}

/// "1 file", "3 files".
pub(super) fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// An agent's "~2 min" in seconds ("~10 sec", "~1 h", "30 s", "1.5 hours"); None if it says
/// no time this way.
pub(super) fn eta_seconds(eta: &str) -> Option<u64> {
    let eta = eta.trim().trim_start_matches('~').trim().to_lowercase();
    let split = eta.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
    let (number, unit) = eta.split_at(split);
    let number: f64 = number.parse().ok()?;
    let unit = match unit.trim() {
        "s" | "sec" | "secs" | "second" | "seconds" => 1.,
        "m" | "min" | "mins" | "minute" | "minutes" => 60.,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600.,
        _ => return None,
    };
    Some((number * unit).round() as u64)
}

/// The asks' times added up ("~3 min", "~1 h 5 min"), from those that say one; None if none
/// does. Under a minute in seconds; else in whole minutes (rounded up) first.
pub(super) fn total_eta<'a>(etas: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let seconds: Vec<u64> = etas.into_iter().filter_map(eta_seconds).collect();
    let total: u64 = seconds.iter().sum();
    if seconds.is_empty() {
        return None;
    }
    if total < 60 {
        return Some(format!("~{total} sec"));
    }
    let minutes = total.div_ceil(60);
    Some(match (minutes / 60, minutes % 60) {
        (0, m) => format!("~{m} min"),
        (h, 0) => format!("~{h} h"),
        (h, m) => format!("~{h} h {m} min"),
    })
}

/// An ask open since `at` (Unix seconds): "waiting 40 min" once it has waited half an hour.
pub(super) fn waiting(at: u64, now: u64) -> Option<String> {
    let waited = now.saturating_sub(at);
    match waited {
        w if w < 30 * 60 => None,
        w if w < 3600 => Some(format!("waiting {} min", w / 60)),
        w if w < 86400 => Some(format!("waiting {} h", w / 3600)),
        w => Some(format!("waiting {} d", w / 86400)),
    }
}

/// A todo's header: its count ("5/6") and summary ("now: building").
pub(super) fn todo_head(todo: &Value) -> (String, String) {
    let (done, all) = loom_core::todo::progress(todo);
    let now = todo["now"].as_str().unwrap_or_default();
    (format!("{done}/{all}"), if now.is_empty() { String::new() } else { format!("now: {now}") })
}

/// The done-steps row: "✓ 5 done", "✓ 5 done · 1 skipped" (None: neither).
pub(super) fn done_label(todo: &Value) -> Option<String> {
    let steps = todo["steps"].as_array().map(Vec::as_slice).unwrap_or_default();
    let of = |status: &str| steps.iter().filter(|s| s["status"] == status).count();
    match (of("done"), of("skipped")) {
        (0, 0) => None,
        (done, 0) => Some(format!("✓ {done} done")),
        (0, skipped) => Some(format!("{skipped} skipped")),
        (done, skipped) => Some(format!("✓ {done} done · {skipped} skipped")),
    }
}

/// What a screen reader hears of new asks: "Your move: 1 new from Ada, 2 new from Bo".
pub(super) fn announcement(widget: &str, by: &[(String, usize)]) -> Option<String> {
    (!by.is_empty()).then(|| format!("{widget}: {}", by.iter().map(|(agent, n)| format!("{n} new from {agent}")).collect::<Vec<_>>().join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn agent(id: u32, title: &str) -> SideAgent {
        SideAgent::from(&json!({ "id": id.to_string(), "title": title, "project_id": "/p", "status": "idle" })).unwrap()
    }

    fn ask(id: &str, agent: u32) -> Value {
        json!({ "id": id, "agent": agent.to_string(), "text": id, "eta": "~1 min", "done": false })
    }

    fn decision(id: &str, state: &str) -> Value {
        json!({ "id": id, "project": "/p", "agent": "Ada", "what": id, "state": state })
    }

    struct Data {
        /// In the order `mine` gives them: the focused one first.
        agents: Vec<SideAgent>,
        moves: Vec<Value>,
        decisions: Vec<Value>,
        made: Vec<Value>,
        todos: HashMap<u32, Value>,
    }

    impl Data {
        fn lists(&self, focused: u32) -> Lists<'_> {
            Lists { agents: &self.agents, focused: Some(focused), project: Some("/p"), moves: Some(&self.moves), decisions: Some(&self.decisions), made: Some(&self.made), todos: &self.todos }
        }
    }

    fn data() -> Data {
        let todo = |now: &str| json!({ "now": now, "steps": [{ "title": "a", "status": "done" }, { "title": "b", "status": "doing" }] });
        Data {
            agents: vec![agent(1, "Ada"), agent(2, "Bo"), agent(3, "رضا")],
            moves: (0..20).map(|i| ask(&format!("m{i}"), [1, 2, 3][i % 3])).collect(),
            decisions: vec![decision("d1", "proposed"), decision("d2", "confirmed")],
            made: vec![json!({ "id": "f1", "agent": "1", "path": "/p/a.md" }), json!({ "id": "f2", "agent": "2", "path": "/p/b.md" })],
            todos: HashMap::from([(1, todo("building")), (2, todo("bisecting"))]),
        }
    }

    #[test]
    fn boxes_keep_a_fixed_order_and_say_their_counts() {
        let d = data();
        let m = build(&d.lists(1));
        let kinds: Vec<u8> = m.shown.iter().map(|s| s.kind.rank()).collect();
        assert_eq!(kinds, [0, 1, 2, 3, 4]);
        let heads: Vec<(&str, &str, &str)> = m.shown.iter().map(|s| (s.head.title, s.head.count.as_str(), s.head.summary.as_str())).collect();
        assert_eq!(heads[0], ("Your move", "20 open", "~20 min"));
        assert_eq!(heads[1], ("Decisions", "1 to confirm", "d1"));
        assert_eq!(heads[2], ("Todo", "1/2", "now: building"));
        assert_eq!(heads[3], ("Made", "1 file", "a.md"));
        assert_eq!(heads[4], ("Other agents", "2 agents", ""));
        assert_eq!(m.asks.iter().map(|(id, _, a)| (*id, a.len())).collect::<Vec<_>>(), [(1, 7), (2, 7), (3, 6)], "the focused agent's first");
        let empty = Data { agents: vec![agent(1, "Ada")], moves: vec![], decisions: vec![], made: vec![], todos: HashMap::new() };
        assert!(build(&empty.lists(1)).shown.is_empty(), "nothing: no box");
    }

    #[test]
    fn your_move_caps_its_rows_across_agents() {
        assert_eq!(cap_asks(&[7, 7, 6], 5, false), (vec![5, 0, 0], 15));
        assert_eq!(cap_asks(&[2, 1, 6], 5, false), (vec![2, 1, 2], 4));
        assert_eq!(cap_asks(&[2, 1], 5, false), (vec![2, 1], 0));
        assert_eq!(cap_asks(&[7, 7, 6], 5, true), (vec![7, 7, 6], 0));
        assert_eq!(capped(6, 3, false), (3, 3));
        assert_eq!(capped(6, 3, true), (6, 0));
    }

    #[test]
    fn a_focus_switch_lights_no_dot() {
        let mut d = data();
        let mut folds = Folds::default();
        for s in build(&d.lists(1)).shown {
            folds.fold(s.kind, s.print);
        }
        // (as `mine` orders them: the focused agent first)
        d.agents.rotate_left(1);
        for s in build(&d.lists(2)).shown {
            assert!(!folds.news(s.kind, s.print), "{:?} after the switch", s.kind);
        }
        d.agents.rotate_right(1);
        for s in build(&d.lists(1)).shown {
            assert!(!folds.news(s.kind, s.print), "{:?} back again", s.kind);
        }
        assert!(folds.folded(Kind::Todo(1)) && !folds.folded(Kind::Todo(2)), "each agent's todo folds apart");
    }

    #[test]
    fn a_folded_box_marks_news_and_your_move_never_folds() {
        let mut d = data();
        let mut folds = Folds::default();
        for s in build(&d.lists(1)).shown {
            folds.fold(s.kind, s.print);
        }
        assert!(!folds.folded(Kind::YourMove));
        d.made.push(json!({ "id": "f3", "agent": "1", "path": "/p/c.md" }));
        let m = build(&d.lists(1));
        let dots: Vec<&str> = m.shown.iter().filter(|s| folds.news(s.kind, s.print)).map(|s| s.head.title).collect();
        assert_eq!(dots, ["Made"]);
        folds.unfold_all();
        assert!(m.shown.iter().all(|s| !folds.folded(s.kind)));
    }

    #[test]
    fn a_new_proposed_decision_reopens_its_box_and_is_announced() {
        let mut d = data();
        let (mut watch, mut folds) = (Watch::default(), Folds::default());
        assert!(watch.take(&d.lists(1)).said.is_none(), "what was there when the lists came is not new");
        for s in build(&d.lists(1)).shown {
            folds.fold(s.kind, s.print);
        }
        d.made.push(json!({ "id": "f3", "agent": "1", "path": "/p/c.md" }));
        let news = watch.take(&d.lists(1));
        assert!(!news.reopen_decisions && news.said.is_none() && news.fresh == ["f3"], "a file is passive");
        d.decisions.insert(0, json!({ "id": "d3", "project": "/p", "agent": "Bo", "what": "x", "state": "proposed" }));
        d.moves.push(ask("m20", 3));
        let news = watch.take(&d.lists(1));
        assert!(news.reopen_decisions);
        assert_eq!(news.said.as_deref(), Some("Your move: 1 new from رضا; Decisions: 1 new from Bo"));
        // (as the panel does with it)
        let decisions = build(&d.lists(1)).shown.iter().find(|s| s.head.title == "Decisions").map(|s| s.kind).unwrap();
        assert!(folds.folded(decisions));
        folds.unfold(decisions);
        assert!(!folds.folded(decisions));
        d.decisions.insert(0, json!({ "id": "d4", "project": "/elsewhere", "agent": "Cy", "what": "y", "state": "proposed" }));
        let news = watch.take(&d.lists(1));
        assert!(!news.reopen_decisions && news.said.is_none(), "another project's decision");
        d.decisions.insert(0, json!({ "id": "d5", "project": "/p", "agent": "Cy", "what": "z", "state": "proposed" }));
        let none = Lists { project: None, ..d.lists(1) };
        assert!(!watch.take(&none).reopen_decisions, "no project in front: nothing reopens");
    }

    #[test]
    fn summaries_say_counts_times_and_ages() {
        assert_eq!(eta_seconds("~1 min"), Some(60));
        assert_eq!(eta_seconds("~10 sec"), Some(10));
        assert_eq!(eta_seconds("1.5 hours"), Some(5400));
        assert_eq!(eta_seconds("soon"), None);
        assert_eq!(total_eta(["~1 min", "~10 sec", "later"]), Some("~2 min".to_owned()));
        assert_eq!(total_eta(["~10 sec"]), Some("~10 sec".to_owned()));
        assert_eq!(total_eta(["~1 h", "~5 min"]), Some("~1 h 5 min".to_owned()));
        assert_eq!(total_eta(["~59 min", "~30 sec"]), Some("~1 h".to_owned()), "never ~60 min");
        assert_eq!(total_eta(["~1 h", "~59 min", "~30 sec"]), Some("~2 h".to_owned()), "never 1 h 60 min");
        assert_eq!(total_eta(["", "later"]), None);
        assert_eq!(waiting(1000, 1000 + 29 * 60), None);
        assert_eq!(waiting(1000, 1000 + 40 * 60), Some("waiting 40 min".to_owned()));
        assert_eq!(waiting(1000, 1000 + 3 * 3600), Some("waiting 3 h".to_owned()));
        assert_eq!(count(1, "file", "files"), "1 file");
        let todo = json!({ "steps": [{ "status": "done" }, { "status": "done" }, { "status": "skipped" }, { "status": "doing" }] });
        assert_eq!(done_label(&todo).as_deref(), Some("✓ 2 done · 1 skipped"));
        assert_eq!(done_label(&json!({ "steps": [{ "status": "todo" }] })), None);
        assert_eq!(announcement("Your move", &[]), None);
    }
}
