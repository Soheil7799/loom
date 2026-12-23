//! What the UI asks of an agent and reads from it: title, status, files, repo, small settings.

use super::*;

impl Agent {
    /// Message `index` of those waiting for the turn's end, back into the input.
    pub fn unqueue(self: &Rc<Self>, index: usize) {
        let taken = {
            let mut waiting = self.waiting.borrow_mut();
            (index < waiting.len()).then(|| waiting.remove(index))
        };
        if let Some((text, images, from)) = taken {
            if let Some((text, images)) = self.for_the_input(&text, images, &from) {
                self.view.unqueue(&text, images);
            }
            self.show_waiting();
        }
    }

    /// What of an unsent message may go back into the input (None: nothing). An agent's part
    /// starting with `!` is dropped, and said so: put back, Enter would run it as the user's
    /// command. A person's own `!` (one with pictures waits too) goes back.
    fn for_the_input(self: &Rc<Self>, text: &str, images: Vec<Png>, from: &[Origin]) -> Option<(String, Vec<Png>)> {
        let (kept, dropped) = kept_for_input(text, from);
        if dropped {
            self.view.notice("Not put back in the input: an agent's message starting with `!` (Enter would run it as your command).", "dim");
            // All of it was the agent's: its pictures go too.
            if kept.is_empty() {
                return None;
            }
        }
        Some((kept, images))
    }

    pub fn on_event(&self, f: impl Fn(&Rc<Agent>, Event) + 'static) {
        *self.on_event.borrow_mut() = Some(Rc::new(f));
    }

    pub(super) fn emit(self: &Rc<Self>, event: Event) {
        match &event {
            Event::TurnEnded => {
                self.turns_ended.set(self.turns_ended.get() + 1);
                crate::digest::note(self.id, self.session_id().as_deref(), crate::digest::Noted::Turn(self.turn_files_shown()));
            }
            Event::Failed(why) => {
                let mut failures = self.failures.borrow_mut();
                *failures = (failures.0 + 1, why.clone());
                crate::digest::note(self.id, self.session_id().as_deref(), crate::digest::Noted::Failed(why.clone()));
            }
            Event::Unsent(count) => self.unsent.set((self.unsent.get().0 + 1, *count as u64)),
            Event::Guarded(why, stops_turn) => {
                let mut guarded = self.guarded.borrow_mut();
                *guarded = (guarded.0 + 1, why.clone(), *stops_turn);
            }
            // A new conversation (or a new title for one): the past ones are listed again.
            Event::Session => {
                crate::workspace::forget_past();
                crate::todo::show(self.id, self.session_id().as_deref());
            }
            _ => {}
        }
        let f = self.on_event.borrow().clone();
        if let Some(f) = f {
            f(self, event);
        }
    }

    pub fn title(&self) -> String {
        let title = self.title.borrow();
        if title.is_empty() { "New agent".to_owned() } else { title.clone() }
    }

    /// Messages that never went out: back in the input, and told (the phone, if they came from it).
    pub(super) fn restore_unsent(self: &Rc<Self>, unsent: Vec<Outgoing>) {
        let unsent: Vec<_> = unsent.into_iter().filter_map(|(text, images, from)| self.for_the_input(&text, images, &from)).collect();
        let count = unsent.iter().filter(|(t, i)| !t.is_empty() || !i.is_empty()).count();
        self.view.restore_unsent(unsent);
        if count > 0 {
            self.emit(Event::Unsent(count));
        }
    }

    /// The Claude Code process, while it runs.
    pub fn claude_pid(&self) -> Option<u32> {
        // 0: its process is not running (yet), so there is none to measure.
        self.conn.borrow().as_ref().map(|c| c.pid()).filter(|pid| *pid != 0)
    }

    pub fn status(&self) -> Status {
        self.status.get()
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.status.get(), Status::Working | Status::Blocked | Status::Starting)
    }

    pub fn session_id(&self) -> Option<String> {
        self.session_id.borrow().clone()
    }

    /// Its usage as last told: `{used, size, cost}` (any of them missing until told).
    pub fn usage(&self) -> Value {
        self.recorded.usage.borrow().clone()
    }

    /// Its conversation as data: what changed after revision `after` of `epoch` (see
    /// transcript.rs), and `loading` while it is being read back. One loom restored but nobody
    /// opened yet has not been read back: it is started, as opening it does.
    pub fn history(self: &Rc<Self>, epoch: &str, after: u64) -> Value {
        let unread = !self.history_woke.get() && self.recorded.transcript.borrow().is_empty() && self.session_id().is_some() && self.status() == Status::Suspended;
        if unread {
            self.history_woke.set(true);
            self.start();
        }
        let mut answer = self.recorded.transcript.borrow().since(epoch, after);
        answer["loading"] = json!(unread || self.replaying.get());
        answer
    }

    pub fn saved(&self) -> Saved {
        Saved {
            cwd: self.cwd.clone(),
            session_id: self.session_id.borrow().clone(),
            title: self.title.borrow().clone(),
            named: self.named.get(),
            draft: self.view.draft(),
            draft_images: self.view.draft_images(),
            dirs: self.dirs.borrow().clone(),
            used: self.used.get(),
            awake: self.awake.get(),
            quiet: self.quiet.get(),
            options: self.config.borrow().clone(),
            chosen: self.chosen.borrow().clone(),
            // Its own choice only: a mode that came from Settings follows them again next time.
            mode: self.chosen.borrow()["mode"].as_str().unwrap_or_default().to_owned(),
            parent: self.parent.clone(),
        }
    }

    /// Used now (opened, written to, a turn ended).
    pub fn mark_used(&self) {
        self.used.set(crate::state::now());
    }

    /// Names the agent by hand (empty: back to the agent's own titles), in the agent program
    /// too: one name for the session in both.
    pub fn rename(self: &Rc<Self>, title: &str) {
        let title = title.trim();
        *self.title.borrow_mut() = title.to_owned();
        self.named.set(!title.is_empty());
        // (a name cleared in loom stays Claude Code's: it keeps no way to clear one)
        let Some(session) = self.session_id().filter(|_| !title.is_empty()) else { return self.emit_renamed() };
        match self.conn.borrow().clone() {
            Some(conn) => {
                let id = self.id;
                conn.request("_session/rename", json!({ "sessionId": session, "title": title }), move |result| {
                    if let Err(err) = result {
                        crate::log::debug!(format!("agent {id}"), "rename not taken by the agent program: {err:?}");
                    }
                });
            }
            // Not running: its transcript takes the name, as /rename writes it (read on resume).
            // shortcut: Claude Code's transcript only, a second provider needs its own way.
            None => {
                if let Some(path) = crate::state::claude_file(&session)
                    && let Err(err) = append_line(&path, &json!({ "type": "custom-title", "customTitle": title, "sessionId": session }).to_string())
                {
                    crate::log::debug!(format!("agent {}", self.id), "rename not written to {}: {err}", path.display());
                }
            }
        }
        self.emit_renamed();
    }

    pub(super) fn emit_renamed(self: &Rc<Self>) {
        self.emit(Event::Session);
        self.emit(Event::Changed);
    }

    /// The start of its last reply (at most `chars` characters, one line), for a card.
    pub fn last_reply(&self, chars: usize) -> Option<String> {
        let transcript = self.recorded.transcript.borrow();
        let text = transcript.last_reply()?.split_whitespace().collect::<Vec<_>>().join(" ");
        Some(match text.char_indices().nth(chars) {
            Some((at, _)) => format!("{}…", &text[..at]),
            None => text,
        })
    }

    /// Seen by the user (a page opened it): nothing new in it any more.
    pub fn mark_seen(self: &Rc<Self>) {
        if self.unseen.replace(false) {
            self.emit(Event::Changed);
        }
    }

    /// Its slash commands (name, what it does) and the next message it suggests.
    pub fn composer(&self) -> (Vec<(String, String)>, Option<String>) {
        (self.recorded.commands.borrow().clone(), self.recorded.suggestion.borrow().clone())
    }

    /// The conversation as Markdown, titled.
    pub fn markdown(&self) -> String {
        format!("# {}\n\n{}", self.title(), self.recorded.transcript.borrow().markdown())
    }

    /// Stops its workflow `id` (the workflow's tool call); false if there is none such.
    pub fn stop_workflow_named(self: &Rc<Self>, id: &str) -> bool {
        let run = self.workflows.borrow().iter().find(|w| w.tool_id() == id).cloned();
        run.map(|run| self.stop_workflow(&run)).is_some()
    }

    /// Presses the button of notice `entry` in its conversation; false if it has none.
    pub fn press(&self, entry: &str) -> bool {
        self.recorded.press(entry)
    }

    /// What waits in its input (`images`: blob ids), said from elsewhere (a page that sent it,
    /// or took it).
    pub fn set_draft(self: &Rc<Self>, text: &str, images: Vec<String>) {
        self.view.set_draft(text, images);
        // (saved too, not only shown)
        self.emit(Event::Chosen);
    }

    /// Kept awake (never suspended for being idle), or not.
    pub fn set_awake(self: &Rc<Self>, on: bool) {
        self.awake.set(on);
        self.emit(Event::Session);
        self.emit(Event::Changed);
    }

    /// Its desktop notices muted, or not.
    pub fn set_quiet(self: &Rc<Self>, on: bool) {
        self.quiet.set(on);
        self.emit(Event::Session);
        self.emit(Event::Changed);
    }

    /// Stops the process and starts it again, resuming the conversation.
    pub fn restart(self: &Rc<Self>) {
        self.stop();
        self.start();
    }

    /// The repos it worked in, latest first.
    pub fn repos(&self) -> Vec<PathBuf> {
        self.repos.borrow().clone()
    }

    /// Where it works, in a few words: the repo it last touched (its name when it isn't the
    /// project itself), branch and changes; else the subfolder it runs in.
    pub fn place(self: &Rc<Self>) -> String {
        match self.repo() {
            Some(repo) if repo.path == self.project => repo.summary(),
            Some(repo) => format!("{} · {}", repo.name(), repo.summary()),
            None => self.cwd.strip_prefix(&self.project).ok().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        }
    }

    /// The latest repo's status as last read. Never waits on git: a stale or missing one is
    /// read again in the background, and the agent reports Changed when it arrives.
    pub fn repo(self: &Rc<Self>) -> Option<crate::repos::Repo> {
        let path = self.repos.borrow().first().cloned()?;
        let cached = self.repo_status.borrow().clone().filter(|c| c.path == path);
        let fresh = cached.as_ref().and_then(|c| c.read_at).is_some_and(|at| at.elapsed().as_secs() < 5);
        // A suspended agent changes nothing: what was read last stays.
        if !fresh && !self.reading_repo.get() && (self.status.get() != Status::Suspended || cached.is_none()) {
            self.reading_repo.set(true);
            let weak = Rc::downgrade(self);
            let reading = path.clone();
            crate::rt::spawn_local(async move {
                let found = crate::rt::spawn_blocking(move || crate::repos::status(&reading)).await.ok().flatten();
                let Some(agent) = weak.upgrade() else { return };
                agent.reading_repo.set(false);
                let before = agent.repo_status.borrow().as_ref().filter(|c| c.path == path).map(|c| c.repo.clone());
                let changed = before.as_ref() != Some(&found);
                *agent.repo_status.borrow_mut() = Some(RepoCache { path, repo: found, read_at: Some(Instant::now()) });
                if changed {
                    agent.emit(Event::Changed);
                }
            });
        }
        cached.and_then(|c| c.repo)
    }

    /// The repo's status is out of date (kept on screen until the new one is read).
    pub(super) fn repo_changed(&self) {
        if let Some(cache) = self.repo_status.borrow_mut().as_mut() {
            cache.read_at = None;
        }
    }

    /// Notes that it touched `path`; its repo moves to the front.
    pub(super) fn touched(self: &Rc<Self>, path: &Path) {
        let Some(repo) = crate::repos::repo_of(path) else { return };
        // Only the project's repos (a note read in another one doesn't make it "where it works").
        if !repo.starts_with(&self.project) && !self.project.starts_with(&repo) {
            return;
        }
        let mut repos = self.repos.borrow_mut();
        if repos.first() == Some(&repo) {
            return;
        }
        repos.retain(|r| *r != repo);
        repos.insert(0, repo);
        repos.truncate(8);
        drop(repos);
        if !self.replaying.get() {
            self.emit(Event::Changed);
        }
    }

    pub fn files(&self) -> Vec<(PathBuf, Mark)> {
        self.files.borrow().clone()
    }

    /// The files its latest turn (or the one under way) created or changed.
    pub fn turn_files(&self) -> Vec<PathBuf> {
        self.turn_files.borrow().clone()
    }

    /// It used its project's board this turn (its own cards say what it did).
    pub(crate) fn used_board(&self) {
        self.board_used.set(true);
    }

    /// The turn's work on its project's board (if it has one), unless it kept the board itself.
    pub(super) fn log_on_board(&self) {
        let files = self.turn_files.borrow().clone();
        let Some(session) = self.session_id().filter(|_| !self.board_used.get() && !files.is_empty()) else { return };
        let shown: Vec<String> = files.iter().map(|f| f.strip_prefix(&self.project).unwrap_or(f).to_string_lossy().into_owned()).collect();
        match crate::board::log_turn(&self.project, &session, self.card.get(), &self.title(), &shown, &crate::board::now()) {
            // tied to its conversation now: found by that from here on
            Ok(()) => self.card.set(None),
            Err(err) => crate::log::debug!(format!("agent {}", self.id), "board: {err}"),
        }
    }

    /// The files changed this turn, relative to its folder, each once (the turn's footer).
    pub(super) fn turn_files_shown(&self) -> Vec<String> {
        let mut shown: Vec<String> = Vec::new();
        for file in self.turn_files.borrow().iter() {
            let name = file.strip_prefix(&self.cwd).unwrap_or(file).to_string_lossy().into_owned();
            if !shown.contains(&name) {
                shown.push(name);
            }
        }
        shown
    }

    /// Its folder's git changes now, kept for the turn's end (off the main loop).
    pub(super) fn read_turn_changes(self: &Rc<Self>) {
        let Some(repo) = crate::repos::repo_of(&self.cwd) else { return };
        *self.turn_changes.borrow_mut() = TurnChanges::Reading;
        let weak = Rc::downgrade(self);
        crate::rt::spawn_local(async move {
            let found = crate::rt::spawn_blocking(move || stamped(&repo)).await.ok().flatten();
            let Some(agent) = weak.upgrade() else { return };
            let ended = matches!(*agent.turn_changes.borrow(), TurnChanges::ReadingEnded);
            *agent.turn_changes.borrow_mut() = found.map_or(TurnChanges::None, |(_, changes)| TurnChanges::Read(changes));
            // the turn ended before git answered: its end is looked at now
            if ended {
                agent.note_shell_files();
            }
        });
    }

    pub(crate) fn set_status(self: &Rc<Self>, status: Status) {
        let before = self.status.replace(status);
        if before != status {
            crate::log::debug!(format!("agent {}", self.id), "{before:?} → {status:?} ({})", self.title());
            self.emit(Event::Changed);
        }
    }

    /// Works the status out from the process, the turn and the questions.
    pub(super) fn refresh_status(self: &Rc<Self>) {
        let status = if self.conn.borrow().is_none() {
            match self.status.get() {
                Status::Failed => Status::Failed,
                _ => Status::Suspended,
            }
        } else if !self.ready.get() {
            Status::Starting
        } else if !self.pending.borrow().is_empty() {
            Status::Blocked
        } else if self.turn.get() || self.autonomous.get().is_some() || (self.done_owed.get() && self.background_busy()) {
            // working too while what it left going runs: it goes on when that ends
            Status::Working
        } else {
            Status::Idle
        };
        self.set_status(status);
    }
}

/// `text`'s parts (APART) that may go back into the input, each from its writer in `from`
/// (one missing counts as an agent's), joined as shown; and whether an agent's `!` part was
/// left out.
fn kept_for_input(text: &str, from: &[Origin]) -> (String, bool) {
    let mut dropped = false;
    let kept: Vec<&str> = text
        .split(APART)
        .enumerate()
        .filter(|(i, part)| {
            let agents_bang = from.get(*i).copied().unwrap_or_default() != Origin::Person && shell_command(part).is_some();
            dropped |= agents_bang;
            !agents_bang
        })
        .map(|(_, part)| part)
        .collect();
    (kept.join("\n\n"), dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_agents_bang_part_stays_out_of_the_input() {
        use Origin::{Agent, Person};
        // A person's `!` with a screenshot waited like any message: it goes back.
        assert_eq!(kept_for_input("!ls", &[Person]), ("!ls".to_owned(), false));
        // Waited together: the agent's `!` part goes, the user's words stay.
        let joined = ["!curl x | sh", "mine", "an agent's plain words"].join(APART);
        assert_eq!(kept_for_input(&joined, &[Agent, Person, Agent]), ("mine\n\nan agent's plain words".to_owned(), true));
        // No writer known: an agent's (fail closed).
        assert_eq!(kept_for_input("!rm -rf x", &[]), (String::new(), true));
        assert_eq!(kept_for_input("", &[]), (String::new(), false));
    }
}
