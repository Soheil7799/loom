//! The window's copies of the core API's resources it draws (warp): subscribed once, kept up
//! to date by applying what comes; a gap asks for a fresh snapshot.

use std::cell::{Ref, RefCell};
use std::rc::Rc;
use std::path::PathBuf;

use crate::agent::Status;
use crate::api::{Applied, Body, Mirror, Op};

use super::conn::Sub;
use serde_json::Value;

pub struct Feed {
    sub: Rc<Sub>,
    mirror: Rc<RefCell<Mirror>>,
}

impl Feed {
    /// Follows `resource`; `ready` is called when something new waits (call `update` then).
    pub fn new(resource: &str, ready: impl Fn() + 'static) -> Option<Feed> {
        let sub = Rc::new(super::conn::subscribe(resource, ready)?);
        let feed = Feed { sub, mirror: Rc::default() };
        feed.update();
        Some(feed)
    }

    /// Applies what waits; says what changed (a window drawing a long list redraws only that).
    pub fn update(&self) -> Changed {
        let mut changed = Changed::Nothing;
        loop {
            let messages = self.sub.drain();
            if messages.is_empty() {
                return changed;
            }
            for m in &messages {
                changed.add(&m.body);
            }
            // What follows a gap is dropped by the copy until the snapshot asked for comes.
            let mut gap = false;
            {
                let mut mirror = self.mirror.borrow_mut();
                // Every one applied (not `any`: the copy takes each message's number).
                for m in &messages {
                    gap |= mirror.apply(m) == Applied::Gap;
                }
            }
            // Asked with the copy let go: asking may call back into `update`.
            if gap {
                self.sub.resync();
            }
        }
    }

    /// Whether its copy is whole (a snapshot came in full, no resync since).
    pub fn synced(&self) -> bool {
        self.mirror.borrow().synced
    }

    pub fn items(&self) -> Ref<'_, Vec<Value>> {
        Ref::map(self.mirror.borrow(), |m| &m.items)
    }
}

/// What an `update` changed in a feed's items.
#[derive(Clone, Debug, PartialEq)]
pub enum Changed {
    Nothing,
    /// Only the items with these ids (changed, or added at the end).
    Items(Vec<String>),
    /// Anything: removed, reordered, a fresh snapshot.
    All,
}

impl Changed {
    fn add(&mut self, body: &Body) {
        let ids: Vec<String> = match body {
            Body::Changes { ops } => {
                let mut ids = Vec::new();
                for op in ops {
                    match op {
                        Op::Upsert { item } => match item["id"].as_str() {
                            Some(id) => ids.push(id.to_owned()),
                            None => return *self = Changed::All,
                        },
                        Op::Append { id, .. } | Op::Bytes { id, .. } => ids.push(id.clone()),
                        Op::Remove { .. } | Op::Order { .. } | Op::Unknown => return *self = Changed::All,
                    }
                }
                ids
            }
            _ => return *self = Changed::All,
        };
        match self {
            Changed::Nothing => *self = Changed::Items(ids),
            Changed::Items(have) => have.extend(ids),
            Changed::All => {}
        }
    }
}

/// An agent as the sidebar draws it (the `agents` resource's item).
#[derive(Clone, PartialEq)]
pub struct SideAgent {
    pub id: u32,
    pub title: String,
    pub project: PathBuf,
    pub project_name: String,
    pub status: Status,
    pub unseen: bool,
    /// When it was last used (Unix seconds; 0: never).
    pub used: u64,
    pub place: String,
    pub edited: usize,
    pub awake: bool,
    /// Why its last turn failed (empty: it didn't).
    pub failed: String,
    /// How many of its questions wait for an answer.
    pub questions: usize,
    /// The files it and another open agent both edited lately, with that agent's id
    /// (`overview`'s `overlaps`: filled by `with_overlaps`, empty from `agents` alone).
    pub overlaps: Vec<(u32, String)>,
    /// What it does now (its phase's words; None: idle), whether it stalled (the status
    /// line's, Keep waiting and all), and whether its phase can turn into a stall as time
    /// passes (the sidebar then makes its rows again each second, as the composer does).
    pub doing: Option<String>,
    pub stalled: bool,
    pub can_stall: bool,
    /// Its turn drives the project's browser now.
    pub browsing: bool,
    /// The open agent that started it (loom_new_agent): its row nests under that one's.
    pub parent: Option<u32>,
}

impl SideAgent {
    pub fn from(item: &Value) -> Option<SideAgent> {
        // (as at now: a stall that begins later shows when the rows are made again, `can_stall`)
        let line = super::status::line_now(item, crate::state::now() as i64);
        Some(SideAgent {
            id: item["id"].as_str()?.parse().ok()?,
            title: item["title"].as_str().unwrap_or_default().to_owned(),
            project: PathBuf::from(item["project_id"].as_str()?),
            project_name: item["project"].as_str().unwrap_or_default().to_owned(),
            status: Status::from_css(item["status"].as_str().unwrap_or_default()),
            unseen: item["unseen"].as_bool().unwrap_or(false),
            used: crate::api::seconds(&item["used"]).map_or(0, |s| s.max(0) as u64),
            place: item["place"].as_str().unwrap_or_default().to_owned(),
            edited: item["edited"].as_u64().unwrap_or(0) as usize,
            awake: item["awake"].as_bool().unwrap_or(false),
            failed: item["failed"]["why"].as_str().unwrap_or_default().to_owned(),
            questions: item["questions"].as_u64().unwrap_or(0) as usize,
            overlaps: Vec::new(),
            doing: line.as_ref().map(|l| l.phase.clone()),
            stalled: line.is_some_and(|l| l.stalled),
            can_stall: crate::agent::can_stall(item["phase"]["kind"].as_str().unwrap_or_default()),
            browsing: item["browsing"].as_bool().unwrap_or(false),
            parent: item["parent"].as_str().and_then(|p| p.parse().ok()),
        })
    }

    /// With its overlapping edits as `cards` (the `overview` resource's items) say.
    pub fn with_overlaps(mut self, cards: &[Value]) -> SideAgent {
        self.overlaps = overlaps_in(self.id, cards);
        self
    }
}

/// Agent `id`'s overlaps as its card among `cards` says (none without one).
fn overlaps_in(id: u32, cards: &[Value]) -> Vec<(u32, String)> {
    let card = cards.iter().find(|c| c["id"].as_str().and_then(|i| i.parse::<u32>().ok()) == Some(id));
    let overlaps = card.and_then(|c| c["overlaps"].as_array()).map(Vec::as_slice).unwrap_or_default();
    overlaps.iter().filter_map(|o| Some((o["agent"].as_str()?.parse().ok()?, o["file"].as_str()?.to_owned()))).collect()
}

/// Whether `cards` give any of `agents` other overlaps than it has (a card's other changes, a
/// reply streaming, don't count).
pub fn overlaps_moved(agents: &[SideAgent], cards: &[Value]) -> bool {
    agents.iter().any(|a| overlaps_in(a.id, cards) != a.overlaps)
}

/// Whether any of `agents` that can stall has turned (a stall begun, or ended by Keep
/// waiting) as `items` (the `agents` resource's) say now: only those are worked out again.
pub fn stalls_turned(agents: &[SideAgent], items: &[Value]) -> bool {
    agents.iter().filter(|a| a.can_stall).any(|a| {
        let item = items.iter().find(|i| i["id"].as_str().and_then(|id| id.parse::<u32>().ok()) == Some(a.id));
        item.and_then(SideAgent::from).is_some_and(|now| now.stalled != a.stalled)
    })
}

/// A project as the sidebar draws it (the `projects` resource's item).
#[derive(Clone, PartialEq)]
pub struct SideProject {
    pub path: PathBuf,
    pub name: String,
    pub collapsed: bool,
}

impl SideProject {
    pub fn from(item: &Value) -> Option<SideProject> {
        Some(SideProject {
            path: PathBuf::from(item["id"].as_str()?),
            name: item["name"].as_str().unwrap_or_default().to_owned(),
            collapsed: item["collapsed"].as_bool().unwrap_or(false),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn changes_name_their_items_and_anything_else_is_all() {
        let mut c = Changed::Nothing;
        c.add(&Body::Changes { ops: vec![Op::Append { id: "e7".into(), field: "text".into(), text: "x".into() }] });
        c.add(&Body::Changes { ops: vec![Op::Upsert { item: json!({"id": "e8"}) }] });
        assert_eq!(c, Changed::Items(vec!["e7".into(), "e8".into()]));
        c.add(&Body::Changes { ops: vec![Op::Remove { id: "e1".into() }] });
        assert_eq!(c, Changed::All);
        let mut c = Changed::Nothing;
        c.add(&Body::Synced);
        assert_eq!(c, Changed::All);
    }

    #[test]
    fn an_agent_takes_its_overlaps_from_its_overview_card() {
        let a = SideAgent::from(&json!({ "id": "7", "project_id": "/p" })).unwrap();
        assert!(a.overlaps.is_empty());
        let cards = [json!({ "id": "6", "overlaps": [{ "agent": "7", "file": "x" }] }), json!({ "id": "7", "overlaps": [{ "agent": "6", "file": "src/api.rs" }, { "agent": "?", "file": "y" }] })];
        assert_eq!(a.clone().with_overlaps(&cards).overlaps, vec![(6, "src/api.rs".to_owned())], "its own card's, a bad id dropped");
        assert!(a.with_overlaps(&[]).overlaps.is_empty(), "no card yet");
    }

    #[test]
    fn an_agent_says_its_stall_from_its_phase_not_from_loomd() {
        let now = crate::state::now() as i64;
        let thinking = |heard: i64| json!({ "id": "7", "project_id": "/p", "phase": { "kind": "thinking", "text": "Thinking", "since": crate::api::time(now - 5000) }, "heard": crate::api::time(heard) });
        let quiet = SideAgent::from(&thinking(now - 5000)).unwrap();
        assert!(quiet.stalled && quiet.can_stall, "quiet past the limit: a stall, though loomd hasn't said `stalled`");
        let speaking = SideAgent::from(&thinking(now)).unwrap();
        assert!(!speaking.stalled && speaking.can_stall, "heard just now: none yet, but one may come");
        let tool = SideAgent::from(&json!({ "id": "7", "project_id": "/p", "phase": { "kind": "tool", "text": "Running ls", "since": crate::api::time(now - 5000) } })).unwrap();
        assert!(!tool.stalled && !tool.can_stall, "a tool never stalls: nothing to watch");
        assert!(!SideAgent::from(&json!({ "id": "7", "project_id": "/p" })).unwrap().can_stall, "idle");
        // As drawn a moment ago (not yet stalled), the same item now quiet past the limit.
        let drawn = [SideAgent { stalled: false, ..quiet.clone() }];
        assert!(stalls_turned(&drawn, &[thinking(now - 5000)]), "a stall began");
        assert!(!stalls_turned(&[quiet], &[thinking(now - 5000)]), "no change: no redraw");
        assert!(!stalls_turned(&[SideAgent { can_stall: false, ..speaking }], &[thinking(now - 5000)]), "one that can't stall isn't looked at");
    }

    #[test]
    fn only_a_change_of_overlaps_moves_them() {
        let card = |reply: &str, overlaps: Value| json!({ "id": "7", "reply": reply, "overlaps": overlaps });
        let before = [card("hel", json!([{ "agent": "6", "file": "a.rs" }]))];
        let agents = [SideAgent::from(&json!({ "id": "7", "project_id": "/p" })).unwrap().with_overlaps(&before)];
        assert!(!overlaps_moved(&agents, &[card("hello, streaming on", json!([{ "agent": "6", "file": "a.rs" }]))]), "a reply streaming: nothing to redraw");
        assert!(overlaps_moved(&agents, &[card("hel", json!([]))]), "aged out");
        assert!(overlaps_moved(&agents, &[card("hel", json!([{ "agent": "6", "file": "a.rs" }, { "agent": "8", "file": "a.rs" }]))]), "another agent");
    }
}
