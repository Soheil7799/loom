//! A project's board: `.loom/board.md` in the project folder, in the Obsidian Kanban plugin's
//! format (it opens as a board there too). Lanes are `## ` headings; a card is a `- [ ]` item
//! (`- [x]` once done), its description the lines indented under it, its last line loom's own:
//! `— c12 · created 2026-11-10 13:05 · started … · done … · by review`. What loom doesn't know
//! (the front matter, the plugin's settings, lines of the user's own in a lane) is kept as it was.

use std::path::{Path, PathBuf};

/// The lanes a new board gets.
pub const LANES: [&str; 4] = ["Backlog", "To do", "Doing", "Done"];

const HEAD: &str = "---\n\nkanban-plugin: board\n\n---\n";
const TAIL: &str = "%% kanban:settings\n```\n{\"kanban-plugin\":\"board\"}\n```\n%%\n";

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Card {
    pub id: u32,
    pub title: String,
    pub body: String,
    pub done: bool,
    /// Local times, "YYYY-MM-DD HH:MM".
    pub created: String,
    pub started: String,
    pub finished: String,
    /// Who filed it: "you", an agent's title, "review"…
    pub by: String,
    /// The conversation whose work it logs (filled in by loom: `log_turn`).
    pub session: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lane {
    pub title: String,
    pub cards: Vec<Card>,
    /// Lines that are no card (a plain bullet, a paragraph, the plugin's own marks), each with
    /// how many of the lane's cards come before it (LAST: all of them, whatever is added).
    loose: Vec<(usize, String)>,
}

/// Where the plugin's `***` stays, which it puts between the last lane and the archive.
const LAST: usize = usize::MAX;

impl Lane {
    fn new(title: &str) -> Lane {
        Lane { title: title.to_owned(), cards: Vec::new(), loose: Vec::new() }
    }

    /// Its card `at` taken out; the user's lines stay between the cards they were between.
    fn take(&mut self, at: usize) -> Card {
        self.loose.iter_mut().filter(|(n, _)| *n > at && *n != LAST).for_each(|(n, _)| *n -= 1);
        self.cards.remove(at)
    }

    /// `card` put in as its card `at`.
    fn put(&mut self, at: usize, card: Card) {
        self.loose.iter_mut().filter(|(n, _)| *n > at && *n != LAST).for_each(|(n, _)| *n += 1);
        self.cards.insert(at, card);
    }

    /// The user's own lines that come after `after` of its cards, apart from the cards around
    /// them (a paragraph right under a card would be read as the card's).
    fn render_loose(&self, after: std::ops::RangeInclusive<usize>, out: &mut String) {
        let lines: Vec<&str> = self.loose.iter().filter(|(at, _)| after.contains(at)).map(|(_, line)| line.as_str()).collect();
        if lines.is_empty() {
            return;
        }
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
        out.push_str(&lines.join("\n"));
        out.push_str("\n\n");
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Board {
    pub lanes: Vec<Lane>,
    head: String,
    tail: String,
    /// The highest id in the archive: new cards come after it (no c12 twice).
    floor: u32,
}

/// Where `project`'s board is.
pub fn path(project: &Path) -> PathBuf {
    project.join(".loom").join("board.md")
}

/// Where its archived cards go: a board of its own, newest first.
pub fn archive_path(project: &Path) -> PathBuf {
    project.join(".loom").join("board-archive.md")
}

/// Done's cards moved to the archive (written first: a card is never in neither). How many.
pub fn archive(project: &Path) -> Result<usize, String> {
    let mut board = Board::load(project).map_err(|e| e.to_string())?;
    let Some(done) = board.lanes.iter().position(|l| l.title.eq_ignore_ascii_case("done")) else { return Ok(0) };
    let lane = &mut board.lanes[done];
    let cards: Vec<Card> = (0..lane.cards.len()).map(|_| lane.take(0)).collect();
    if cards.is_empty() {
        return Ok(0);
    }
    let file = archive_path(project);
    let archive = read(&file).map_err(|e| e.to_string())?;
    let mut archive = archive.unwrap_or_else(|| Board { lanes: vec![Lane::new("Archived")], ..Board::default() });
    // (a board file always has a lane: parse gives the default ones to an empty file)
    cards.iter().cloned().enumerate().for_each(|(at, card)| archive.lanes[0].put(at, card));
    let failed = |e: std::io::Error| format!("{}: {e}", file.display());
    write_whole(&file, &archive.render()).map_err(failed)?;
    board.save(project).map_err(|e| format!("{}: {e}", path(project).display()))?;
    Ok(cards.len())
}

/// `text` written to `file` through a file beside it, so a reader never sees half of it.
fn write_whole(file: &Path, text: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(file.parent().expect("in .loom"))?;
    crate::state::write_whole(file, text.as_bytes())
}

/// The board `file` holds (None: no such file). One that can't be read is an error, never an
/// empty board: the next save would write that over it.
fn read(file: &Path) -> std::io::Result<Option<Board>> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(Some(Board::parse(&text))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(std::io::Error::new(e.kind(), format!("{} can't be read: {e}", file.display()))),
    }
}

impl Default for Board {
    fn default() -> Board {
        Board { lanes: LANES.iter().map(|t| Lane::new(t)).collect(), head: HEAD.to_owned(), tail: TAIL.to_owned(), floor: 0 }
    }
}

impl Board {
    /// `project`'s board as its file has it (a new one if there is none).
    pub fn load(project: &Path) -> std::io::Result<Board> {
        let mut board = read(&path(project))?.unwrap_or_default();
        board.floor = read(&archive_path(project))?.and_then(|a| a.cards().map(|c| c.id).max()).unwrap_or(0);
        Ok(board)
    }

    /// Written back whole (through a file beside it, so a reader never sees half of it).
    pub fn save(&self, project: &Path) -> std::io::Result<()> {
        write_whole(&path(project), &self.render())
    }

    /// The id a new card gets.
    fn next_id(&self) -> u32 {
        self.cards().map(|c| c.id).max().unwrap_or(0).max(self.floor) + 1
    }

    pub fn parse(text: &str) -> Board {
        let (mut head, mut tail) = (String::new(), String::new());
        let mut lanes: Vec<Lane> = Vec::new();
        let mut in_tail = false;
        // The line before is one of the user's own: what is indented under it is its, not a card's.
        let mut loose = false;
        for line in text.lines() {
            if in_tail || line.starts_with("%% kanban:settings") {
                in_tail = true;
                tail.push_str(line);
                tail.push('\n');
                continue;
            }
            if let Some(title) = line.strip_prefix("## ") {
                lanes.push(Lane::new(title.trim()));
                loose = false;
                continue;
            }
            let Some(lane) = lanes.last_mut() else {
                head.push_str(line);
                head.push('\n');
                continue;
            };
            let card = [("- [ ] ", false), ("- [x] ", true), ("- [X] ", true)].into_iter().find_map(|(mark, done)| Some((done, line.strip_prefix(mark)?)));
            if let Some((done, title)) = card {
                lane.cards.push(Card { title: title.trim().to_owned(), done, ..Card::default() });
                loose = false;
            } else if !loose
                && let Some(card) = lane.cards.last_mut()
                && let Some(line) = line.strip_prefix('\t').or_else(|| line.strip_prefix("    ")).or_else(|| line.strip_prefix("  "))
            {
                if !read_meta(card, line) {
                    if !card.body.is_empty() {
                        card.body.push('\n');
                    }
                    card.body.push_str(line);
                }
            } else if loose || !line.trim().is_empty() {
                lane.loose.push((if line.trim_end() == "***" { LAST } else { lane.cards.len() }, line.to_owned()));
                loose = true;
            }
        }
        // (the empty lines between what is written, not what is: `render` puts its own)
        for lane in &mut lanes {
            let (all, mut next) = (std::mem::take(&mut lane.loose), None);
            for (at, line) in all.into_iter().rev() {
                if !line.trim().is_empty() || next == Some(at) {
                    next = Some(at);
                    lane.loose.insert(0, (at, line));
                }
            }
        }
        let mut board = Board { lanes, head: if head.trim().is_empty() { HEAD.to_owned() } else { format!("{}\n", head.trim_end()) }, tail: if tail.is_empty() { TAIL.to_owned() } else { tail }, floor: 0 };
        if board.lanes.is_empty() {
            board.lanes = Board::default().lanes;
        }
        // Cards written by hand (no meta line yet) get ids now.
        let mut next = board.cards().map(|c| c.id).max().unwrap_or(0);
        for card in board.lanes.iter_mut().flat_map(|l| l.cards.iter_mut()).filter(|c| c.id == 0) {
            next += 1;
            card.id = next;
        }
        board
    }

    pub fn render(&self) -> String {
        let mut out = self.head.trim_end().to_owned();
        out.push_str("\n\n");
        for lane in &self.lanes {
            out.push_str(&format!("## {}\n\n", lane.title));
            for (n, card) in lane.cards.iter().enumerate() {
                lane.render_loose(n..=n, &mut out);
                out.push_str(&format!("- [{}] {}\n", if card.done { "x" } else { " " }, card.title));
                for line in card.body.lines() {
                    out.push_str(&format!("\t{line}\n"));
                }
                out.push_str(&format!("\t{}\n", meta(card)));
            }
            // (after the last card, and what cards since gone came before)
            lane.render_loose(lane.cards.len()..=LAST - 1, &mut out);
            lane.render_loose(LAST..=LAST, &mut out);
            if !out.ends_with("\n\n") {
                out.push('\n');
            }
        }
        out.push('\n');
        out.push_str(&self.tail);
        out
    }

    pub fn cards(&self) -> impl Iterator<Item = &Card> {
        self.lanes.iter().flat_map(|l| l.cards.iter())
    }

    fn lane_of(&self, id: u32) -> Option<usize> {
        self.lanes.iter().position(|l| l.cards.iter().any(|c| c.id == id))
    }

    fn lane_named(&self, lane: &str) -> Option<usize> {
        self.lanes.iter().position(|l| l.title.eq_ignore_ascii_case(lane.trim()))
    }

    /// A new card at the end of `lane` (None: the first lane); its id.
    pub fn add(&mut self, lane: Option<&str>, title: &str, body: &str, by: &str, now: &str) -> Result<u32, String> {
        let title = one_line(title);
        if title.is_empty() {
            return Err("a card needs a title".into());
        }
        let at = match lane {
            Some(lane) => self.lane_named(lane).ok_or_else(|| format!("no lane {lane}"))?,
            None => 0,
        };
        let id = self.next_id();
        let mut card = Card { id, title, body: body.trim().to_owned(), created: now.to_owned(), by: one_line(by), ..Card::default() };
        stamp(&mut card, &self.lanes[at].title, now);
        self.lanes[at].cards.push(card);
        Ok(id)
    }

    /// Card `id` to the end of `lane` (or before card `before` there): started on entering
    /// Doing, done (and checked) on entering Done, unchecked if it leaves Done.
    pub fn move_card(&mut self, id: u32, lane: &str, before: Option<u32>, now: &str) -> Result<(), String> {
        let from = self.lane_of(id).ok_or_else(|| format!("no card {id}"))?;
        let to = self.lane_named(lane).ok_or_else(|| format!("no lane {lane}"))?;
        let at = self.lanes[from].cards.iter().position(|c| c.id == id).expect("there");
        let mut card = self.lanes[from].take(at);
        stamp(&mut card, &self.lanes[to].title, now);
        let lane = &mut self.lanes[to];
        let at = before.and_then(|b| lane.cards.iter().position(|c| c.id == b)).unwrap_or(lane.cards.len());
        lane.put(at, card);
        Ok(())
    }

    /// Card `id`'s title and/or description changed; `note` is added below its description.
    pub fn edit(&mut self, id: u32, title: Option<&str>, body: Option<&str>, note: Option<&str>) -> Result<(), String> {
        let card = self.lanes.iter_mut().flat_map(|l| l.cards.iter_mut()).find(|c| c.id == id).ok_or_else(|| format!("no card {id}"))?;
        if let Some(title) = title.map(one_line).filter(|t| !t.is_empty()) {
            card.title = title;
        }
        if let Some(body) = body {
            card.body = body.trim().to_owned();
        }
        if let Some(note) = note.map(str::trim).filter(|n| !n.is_empty()) {
            if !card.body.is_empty() {
                card.body.push('\n');
            }
            card.body.push_str(note);
        }
        Ok(())
    }

    pub fn remove(&mut self, id: u32) -> Result<(), String> {
        let lane = self.lane_of(id).ok_or_else(|| format!("no card {id}"))?;
        if let Some(at) = self.lanes[lane].cards.iter().position(|c| c.id == id) {
            self.lanes[lane].take(at);
        }
        Ok(())
    }
}

/// The dates a lane gives a card arriving in it.
fn stamp(card: &mut Card, lane: &str, now: &str) {
    let lane = lane.to_lowercase();
    if lane == "doing" && card.started.is_empty() {
        card.started = now.to_owned();
    }
    card.done = lane == "done";
    if card.done {
        if card.finished.is_empty() {
            card.finished = now.to_owned();
        }
    } else {
        card.finished.clear();
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn meta(card: &Card) -> String {
    let mut parts = vec![format!("c{}", card.id)];
    for (word, value) in [("created", &card.created), ("started", &card.started), ("done", &card.finished)] {
        if !value.is_empty() {
            parts.push(format!("{word} {value}"));
        }
    }
    if !card.by.is_empty() {
        parts.push(format!("by {}", card.by));
    }
    if !card.session.is_empty() {
        parts.push(format!("session {}", card.session));
    }
    format!("— {}", parts.join(" · "))
}

/// Reads loom's line into `card`; false if `line` isn't one.
fn read_meta(card: &mut Card, line: &str) -> bool {
    let Some(rest) = line.strip_prefix("— c") else { return false };
    let mut parts = rest.split(" · ");
    let Some(id) = parts.next().and_then(|p| p.trim().parse().ok()) else { return false };
    card.id = id;
    for part in parts {
        let (word, value) = part.split_once(' ').unwrap_or((part, ""));
        let value = value.trim().to_owned();
        match word {
            "created" => card.created = value,
            "started" => card.started = value,
            "done" => card.finished = value,
            "by" => card.by = value,
            "session" => card.session = value,
            _ => {}
        }
    }
    true
}

/// A finished turn's work on `project`'s board, if it has one: conversation `session`'s card
/// (made in Done the first time, titled as the agent) gets the files it changed; while it
/// is in Done its date moves on. A board the user moved it off of keeps it where it is.
/// `card`: the card the conversation was started from (Work on this): that one is its card.
pub fn log_turn(project: &Path, session: &str, card: Option<u32>, title: &str, files: &[String], now: &str) -> std::io::Result<()> {
    if files.is_empty() || !path(project).exists() {
        return Ok(());
    }
    let mut board = Board::load(project)?;
    let done = board.lanes.iter().position(|l| l.title.eq_ignore_ascii_case("done")).unwrap_or(board.lanes.len() - 1);
    let at = |pick: &dyn Fn(&Card) -> bool| board.lanes.iter().enumerate().find_map(|(l, lane)| lane.cards.iter().position(pick).map(|c| (l, c)));
    let found = card.and_then(|id| at(&|c| c.id == id)).or_else(|| at(&|c| c.session == session));
    if let Some((l, c)) = found {
        board.lanes[l].cards[c].session = session.to_owned();
    }
    let (lane, at) = match found {
        Some(spot) => spot,
        None => {
            let id = board.next_id();
            let card = Card { id, title: one_line(title), done: true, created: now.to_owned(), started: now.to_owned(), by: one_line(title), session: session.to_owned(), ..Card::default() };
            board.lanes[done].cards.push(card);
            (done, board.lanes[done].cards.len() - 1)
        }
    };
    let card = &mut board.lanes[lane].cards[at];
    let mut lines: Vec<String> = card.body.lines().map(str::to_owned).collect();
    let listed = lines.iter().position(|l| l.starts_with("Files: "));
    let mut all: Vec<String> = listed.map(|i| lines[i]["Files: ".len()..].split(", ").map(str::to_owned).collect()).unwrap_or_default();
    for file in files {
        if !all.contains(file) {
            all.push(file.clone());
        }
    }
    let line = format!("Files: {}", all.join(", "));
    match listed {
        Some(i) => lines[i] = line,
        None => lines.push(line),
    }
    card.body = lines.join("\n");
    if lane == done {
        card.finished = now.to_owned();
    }
    board.save(project)
}

/// How an unattended run ended, as the last line of the card that logs its conversation's work
/// (card `card`, else the one with `session`), in place of the run before's; no card, nothing.
pub fn note_run(project: &Path, session: &str, card: Option<u32>, outcome: &str) -> std::io::Result<()> {
    if !path(project).exists() {
        return Ok(());
    }
    let mut board = Board::load(project)?;
    let id = card.filter(|id| board.cards().any(|c| c.id == *id)).or_else(|| board.cards().find(|c| !session.is_empty() && c.session == session).map(|c| c.id));
    let Some(card) = board.lanes.iter_mut().flat_map(|l| l.cards.iter_mut()).find(|c| Some(c.id) == id) else { return Ok(()) };
    let mut lines: Vec<String> = card.body.lines().filter(|l| !l.starts_with(LAST_RUN)).map(str::to_owned).collect();
    lines.push(format!("{LAST_RUN}{}", one_line(outcome)));
    card.body = lines.join("\n");
    board.save(project)
}

/// The start of a card's line about its last unattended run.
const LAST_RUN: &str = "Last run: ";

/// A board command on `project`'s board (`by`: who it is filed as): `board` reads it,
/// `board_add`, `board_move`, `board_edit` (`note` adds to a description) and
/// `board_remove` change it. None: not a board command.
pub fn act(project: &Path, method: &str, params: &serde_json::Value, by: &str) -> Option<Result<serde_json::Value, String>> {
    use serde_json::json;
    let card = || params["card"].as_u64().map(|c| c as u32).ok_or_else(|| "which card?".to_owned());
    let mut board = match Board::load(project) {
        Ok(board) => board,
        Err(e) => return Some(Err(e.to_string())),
    };
    let now = now();
    let changed = match method {
        "board" => None,
        "board_archive" => return Some(archive(project).map(|n| json!({ "archived": n }))),
        "board_add" => Some(board.add(params["lane"].as_str(), params["title"].as_str().unwrap_or(""), params["body"].as_str().unwrap_or(""), by, &now).map(|id| json!({ "card": id }))),
        "board_move" => Some(card().and_then(|c| board.move_card(c, params["lane"].as_str().ok_or("which lane?")?, params["before"].as_u64().map(|b| b as u32), &now)).map(|()| json!({}))),
        "board_edit" => Some(card().and_then(|c| board.edit(c, params["title"].as_str(), params["body"].as_str(), params["note"].as_str())).map(|()| json!({}))),
        "board_remove" => Some(card().and_then(|c| board.remove(c)).map(|()| json!({}))),
        _ => return None,
    };
    if let Some(result) = changed {
        return Some(result.and_then(|answer| board.save(project).map(|()| answer).map_err(|e| format!("{}: {e}", path(project).display()))));
    }
    Some(Ok(json!({ "project": project.to_string_lossy(), "file": path(project).to_string_lossy(), "lanes": board.lanes.iter().map(|lane| json!({
        "title": lane.title,
        "cards": lane.cards.iter().map(|c| json!({ "id": c.id, "title": c.title, "body": c.body, "done": c.done, "created": c.created, "started": c.started, "finished": c.finished, "by": c.by })).collect::<Vec<_>>(),
    })).collect::<Vec<_>>() })))
}

/// The board commands for people (window, CLI): any project of the sidebar's. Agents reach
/// their own project's board through their loom tools (workspace.rs), bridges none.
pub fn serve() {
    use crate::api::{Error, Principal};
    for method in ["board", "board_add", "board_move", "board_edit", "board_remove", "board_archive"] {
        crate::api::hub().handle(method, move |who, params| {
            if !matches!(who, Principal::Window | Principal::Cli) {
                return Err(Error::Forbidden("a project's board, but from loom's window or the CLI (agents: their loom tools)".into()));
            }
            let project = params["project"].as_str().ok_or_else(|| Error::Invalid("which project?".into()))?;
            let project = crate::project_files::inside(project, &crate::project_files::projects()).map_err(|_| Error::Forbidden("only a project of the sidebar's".into()))?;
            act(&project, method, params, "you").expect("a board command").map_err(Error::Invalid)
        });
    }
}

/// Now, as cards keep it: local time to the minute.
pub fn now() -> String {
    jiff::Zoned::now().strftime("%Y-%m-%d %H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_board_reads_back_as_written_and_keeps_what_it_does_not_know() {
        let mut board = Board::default();
        let a = board.add(None, "Fix the  footer\ntooltip", "It opens under the panel.\nOnly at the bottom.", "review", "2026-11-10 13:05").unwrap();
        let b = board.add(Some("to do"), "Kanban board", "", "you", "2026-11-10 13:06").unwrap();
        board.move_card(a, "Doing", None, "2026-11-10 14:00").unwrap();
        board.move_card(a, "Done", None, "2026-11-10 15:20").unwrap();
        board.edit(b, None, None, Some("Obsidian's format.")).unwrap();
        let text = board.render();
        assert!(text.contains("- [x] Fix the footer tooltip\n\tIt opens under the panel.\n\tOnly at the bottom.\n\t— c1 · created 2026-11-10 13:05 · started 2026-11-10 14:00 · done 2026-11-10 15:20 · by review\n"), "{text}");
        assert!(text.starts_with("---\n\nkanban-plugin: board\n\n---\n") && text.ends_with("%%\n"));
        assert_eq!(Board::parse(&text), board);
        // Back out of Done: unchecked, its done date gone, its start kept.
        board.move_card(a, "Backlog", Some(b), "2026-11-10 16:00").unwrap_or_else(|e| panic!("{e}"));
        let card = board.cards().find(|c| c.id == a).unwrap();
        assert!(!card.done && card.finished.is_empty() && card.started == "2026-11-10 14:00");
    }

    #[test]
    fn a_turns_work_logs_itself_once_per_conversation_where_there_is_a_board() {
        let project = std::env::temp_dir().join(format!("loom-board-log-{}", std::process::id()));
        std::fs::create_dir_all(&project).unwrap();
        log_turn(&project, "s1", None, "Fix it", &["a.rs".into()], "2026-11-10 10:00").unwrap();
        assert!(!path(&project).exists(), "no board, none made");
        Board::default().save(&project).unwrap();
        log_turn(&project, "s1", None, "Fix it", &["a.rs".into()], "2026-11-10 10:00").unwrap();
        log_turn(&project, "s1", None, "Fix it", &["b.rs".into(), "a.rs".into()], "2026-11-10 11:00").unwrap();
        let board = Board::load(&project).unwrap();
        let cards: Vec<&Card> = board.cards().collect();
        assert_eq!(cards.len(), 1);
        assert_eq!((cards[0].body.as_str(), cards[0].finished.as_str(), cards[0].done), ("Files: a.rs, b.rs", "2026-11-10 11:00", true));
        assert_eq!(board.lanes[3].cards[0].session, "s1", "in Done, its conversation kept");
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn done_is_archived_and_its_ids_are_not_given_again() {
        let project = std::env::temp_dir().join(format!("loom-board-archive-{}", std::process::id()));
        std::fs::create_dir_all(&project).unwrap();
        let mut board = Board::default();
        let a = board.add(Some("Done"), "Old", "", "you", "2026-11-10 10:00").unwrap();
        let b = board.add(Some("To do"), "Open", "", "you", "2026-11-10 10:00").unwrap();
        board.save(&project).unwrap();
        assert_eq!(archive(&project), Ok(1));
        assert_eq!(archive(&project), Ok(0), "nothing left in Done");
        let board = Board::load(&project).unwrap();
        assert_eq!(board.cards().map(|c| c.id).collect::<Vec<_>>(), vec![b]);
        let kept = Board::parse(&std::fs::read_to_string(archive_path(&project)).unwrap());
        assert_eq!((kept.lanes[0].title.as_str(), kept.cards().map(|c| c.id).collect::<Vec<_>>()), ("Archived", vec![a]));
        let mut board = Board::load(&project).unwrap();
        assert!(board.add(None, "New", "", "you", "2026-11-10 11:00").unwrap() > a.max(b));
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn a_conversation_started_from_a_card_logs_on_that_card() {
        let project = std::env::temp_dir().join(format!("loom-board-work-{}", std::process::id()));
        std::fs::create_dir_all(&project).unwrap();
        let mut board = Board::default();
        let id = board.add(Some("Doing"), "Archive Done", "", "you", "2026-11-10 10:00").unwrap();
        board.save(&project).unwrap();
        log_turn(&project, "s2", Some(id), "Archive", &["a.rs".into()], "2026-11-10 10:30").unwrap();
        log_turn(&project, "s2", None, "Archive", &["b.rs".into()], "2026-11-10 10:40").unwrap();
        let board = Board::load(&project).unwrap();
        let cards: Vec<&Card> = board.cards().collect();
        assert_eq!(cards.len(), 1, "no second card");
        assert_eq!((cards[0].title.as_str(), cards[0].session.as_str(), cards[0].body.as_str()), ("Archive Done", "s2", "Files: a.rs, b.rs"));
        assert_eq!(board.lanes[2].cards.len(), 1, "still in Doing: the agent or you move it on");
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn a_runs_outcome_replaces_the_last_on_its_card_only() {
        let project = std::env::temp_dir().join(format!("loom-board-run-{}", std::process::id()));
        std::fs::create_dir_all(&project).unwrap();
        note_run(&project, "s3", None, "done").unwrap();
        assert!(!path(&project).exists(), "no board, none made");
        Board::default().save(&project).unwrap();
        note_run(&project, "s3", None, "done").unwrap();
        assert_eq!(Board::load(&project).unwrap().cards().count(), 0, "no card of its own made");
        log_turn(&project, "s3", None, "Nightly", &["a.rs".into()], "2026-11-10 10:00").unwrap();
        note_run(&project, "s3", None, "Unattended run failed: `make` failed (exit 2)").unwrap();
        note_run(&project, "s3", None, "Unattended run done: 1 turn").unwrap();
        let board = Board::load(&project).unwrap();
        assert_eq!(board.cards().next().map(|c| c.body.as_str()), Some("Files: a.rs\nLast run: Unattended run done: 1 turn"));
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn lines_written_by_hand_stay_where_they_are_when_a_card_changes() {
        let project = std::env::temp_dir().join(format!("loom-board-hand-{}", crate::rt::uuid()));
        std::fs::create_dir_all(project.join(".loom")).unwrap();
        let text = "---\n\nkanban-plugin: board\n\n---\n\n## To do\n\nBefore the release:\n\nask first.\n\n- [ ] One\n  two spaces\n\t— c1\n\n- a plain bullet\n\tits own line\n\n- [X] Two\n\t— c2\n\n## Done\n\n**Complete**\n\n***\n\n## Archive\n\n- [x] Old\n\t— c3\n\n\n%% kanban:settings\n```\n{}\n```\n%%\n";
        std::fs::write(path(&project), text).unwrap();
        let board = Board::load(&project).unwrap();
        assert_eq!(board.lanes[0].cards.iter().map(|c| (c.title.as_str(), c.body.as_str(), c.done)).collect::<Vec<_>>(), [("One", "two spaces", false), ("Two", "", true)]);
        assert_eq!(board.render(), text.replace("  two", "\ttwo").replace("[X]", "[x]"));
        assert_eq!(Board::parse(&board.render()), board);
        // A turn's work logged, a card moved off: nothing of the user's gone.
        log_turn(&project, "s1", Some(1), "One", &["a.rs".into()], "2026-11-10 10:00").unwrap();
        act(&project, "board_move", &serde_json::json!({ "card": 1, "lane": "Done" }), "you").unwrap().unwrap();
        archive(&project).unwrap();
        let now = std::fs::read_to_string(path(&project)).unwrap();
        for line in ["Before the release:\n\nask first.\n", "- a plain bullet\n\tits own line\n", "**Complete**\n\n***\n"] {
            assert!(now.contains(line), "{line} in {now}");
        }
        // Not text (a file cut short, another encoding): said, and never written over.
        std::fs::write(path(&project), b"## To do\n\n- [ ] caf\xe9\n").unwrap();
        assert!(act(&project, "board_add", &serde_json::json!({ "title": "New" }), "you").unwrap().is_err());
        assert!(log_turn(&project, "s1", None, "One", &["b.rs".into()], "2026-11-10 11:00").is_err());
        assert_eq!(std::fs::read(path(&project)).unwrap(), b"## To do\n\n- [ ] caf\xe9\n");
        std::fs::remove_dir_all(&project).unwrap();
    }

    #[test]
    fn cards_written_by_hand_in_obsidian_get_ids() {
        let text = "---\n\nkanban-plugin: board\n\n---\n\n## Ideas\n\n- [ ] Email, read only\n\tdrafts, never sending\n- [ ] Another\n\t— c7 · by you\n\n%% kanban:settings\n```\n{\"kanban-plugin\":\"board\",\"x\":1}\n```\n%%\n";
        let board = Board::parse(text);
        let ids: Vec<u32> = board.cards().map(|c| c.id).collect();
        assert_eq!(ids, vec![8, 7]);
        assert_eq!(board.lanes[0].cards[0].body, "drafts, never sending");
        assert!(board.render().contains("\"x\":1"), "the plugin's settings kept");
    }
}
