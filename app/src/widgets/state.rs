//! The panel's own state and words, apart from drawing: which boxes are folded (for this
//! session only), which show all their rows, what arrived since last looked, and each box's
//! header summary.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use serde_json::Value;

/// A widget's box. Todo is the focused agent's (folded per agent).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Kind {
    YourMove,
    Decisions,
    Todo(u32),
    Made,
    Others,
}

impl Kind {
    /// Its place in the panel: fixed, never by activity (boxes that jump are lost).
    pub fn rank(self) -> u8 {
        match self {
            Kind::YourMove => 0,
            Kind::Decisions => 1,
            Kind::Todo(_) => 2,
            Kind::Made => 3,
            Kind::Others => 4,
        }
    }

    /// Your move never folds: what only the user can do stays in sight.
    pub fn folds(self) -> bool {
        self != Kind::YourMove
    }

    /// Its name in element ids.
    pub fn key(self) -> String {
        match self {
            Kind::YourMove => "your-move".to_owned(),
            Kind::Decisions => "decisions".to_owned(),
            Kind::Todo(id) => format!("todo-{id}"),
            Kind::Made => "made".to_owned(),
            Kind::Others => "others".to_owned(),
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

/// A box's content, as a number that changes when it does.
pub(super) fn print(content: &impl Hash) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    content.hash(&mut hasher);
    hasher.finish()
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

/// The asks' times added up ("~3 min"), from those that say one; None if none does.
pub(super) fn total_eta<'a>(etas: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let seconds: Vec<u64> = etas.into_iter().filter_map(eta_seconds).collect();
    let total: u64 = seconds.iter().sum();
    match total {
        _ if seconds.is_empty() => None,
        s if s < 60 => Some(format!("~{s} sec")),
        s if s < 3600 => Some(format!("~{} min", s.div_ceil(60))),
        s if s % 3600 < 60 => Some(format!("~{} h", s / 3600)),
        s => Some(format!("~{} h {} min", s / 3600, (s % 3600).div_ceil(60))),
    }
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

/// What a screen reader hears of new asks: "Your move: 1 new from Ada, 2 new from Bo".
pub(super) fn announcement(widget: &str, by: &[(String, usize)]) -> Option<String> {
    (!by.is_empty()).then(|| format!("{widget}: {}", by.iter().map(|(agent, n)| format!("{n} new from {agent}")).collect::<Vec<_>>().join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn boxes_keep_a_fixed_order() {
        let mut kinds = vec![Kind::Others, Kind::Made, Kind::Todo(7), Kind::Decisions, Kind::YourMove];
        kinds.sort_by_key(|k| k.rank());
        assert_eq!(kinds, [Kind::YourMove, Kind::Decisions, Kind::Todo(7), Kind::Made, Kind::Others]);
    }

    #[test]
    fn your_move_never_folds_and_a_folded_box_marks_news() {
        let mut folds = Folds::default();
        folds.fold(Kind::YourMove, 1);
        assert!(!folds.folded(Kind::YourMove));
        folds.toggle(Kind::Made, 1);
        assert!(folds.folded(Kind::Made) && !folds.news(Kind::Made, 1));
        assert!(folds.news(Kind::Made, 2), "a new file since the fold: the dot");
        folds.fold(Kind::Made, 2);
        assert!(folds.news(Kind::Made, 2), "folding again keeps the print it was folded with");
        folds.toggle(Kind::Made, 2);
        assert!(!folds.folded(Kind::Made) && !folds.news(Kind::Made, 3));
        folds.fold(Kind::Todo(1), 1);
        assert!(!folds.folded(Kind::Todo(2)), "each agent's todo folds apart");
        folds.unfold_all();
        assert!(!folds.folded(Kind::Todo(1)));
    }

    #[test]
    fn only_what_came_after_the_list_is_new() {
        let mut seen = Seen::default();
        assert!(seen.news(None).is_empty());
        assert!(seen.news(Some(vec!["a".into()])).is_empty(), "what was there when it came is not new");
        assert_eq!(seen.news(Some(vec!["a".into(), "b".into()])), ["b"]);
        assert!(seen.news(Some(vec!["b".into()])).is_empty());
    }

    #[test]
    fn a_new_proposed_decision_reopens_its_box() {
        // As the panel does: news among the proposed decisions unfold Decisions.
        let (mut folds, mut seen) = (Folds::default(), Seen::default());
        seen.news(Some(vec!["d1".into()]));
        folds.fold(Kind::Decisions, print(&"d1"));
        if !seen.news(Some(vec!["d1".into()])).is_empty() {
            folds.unfold(Kind::Decisions);
        }
        assert!(folds.folded(Kind::Decisions), "nothing new: it stays folded");
        if !seen.news(Some(vec!["d1".into(), "d2".into()])).is_empty() {
            folds.unfold(Kind::Decisions);
        }
        assert!(!folds.folded(Kind::Decisions));
    }

    #[test]
    fn long_boxes_cap_their_rows() {
        assert_eq!(capped(3, 5, false), (3, 0));
        assert_eq!(capped(20, 5, false), (5, 15));
        assert_eq!(capped(20, 5, true), (20, 0));
        let mut folds = Folds::default();
        folds.toggle_more(Kind::YourMove);
        assert!(folds.more(Kind::YourMove));
        folds.toggle_more(Kind::YourMove);
        assert!(!folds.more(Kind::YourMove));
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
        assert_eq!(total_eta(["", "later"]), None);
        assert_eq!(waiting(1000, 1000 + 29 * 60), None);
        assert_eq!(waiting(1000, 1000 + 40 * 60), Some("waiting 40 min".to_owned()));
        assert_eq!(waiting(1000, 1000 + 3 * 3600), Some("waiting 3 h".to_owned()));
        assert_eq!(count(1, "file", "files"), "1 file");
        assert_eq!(count(3, "file", "files"), "3 files");
        let todo = json!({ "now": "Building", "steps": [{ "title": "a", "status": "done" }, { "title": "b", "status": "doing" }] });
        assert_eq!(todo_head(&todo), ("1/2".to_owned(), "now: Building".to_owned()));
        assert_eq!(announcement("Your move", &[("Ada".into(), 1), ("رضا".into(), 2)]).as_deref(), Some("Your move: 1 new from Ada, 2 new from رضا"));
        assert_eq!(announcement("Your move", &[]), None);
    }
}
