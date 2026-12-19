//! An agent's life after start: failures, activity and settling, login, suspend and stop.

use super::*;

impl Agent {
    /// An error with a way on: Retry starts the agent again (the conversation is kept).
    pub(super) fn offer_retry(self: &Rc<Self>, text: &str) {
        let weak = Rc::downgrade(self);
        self.view.notice_action(
            text,
            "Retry",
            Rc::new(move || {
                // An old card clicked later must not restart an agent that runs again.
                if let Some(agent) = weak.upgrade()
                    && agent.status() == Status::Failed
                {
                    agent.restart();
                }
            }),
        );
    }

    /// An empty conversation view: nothing of the one shown before stays (its subagents,
    /// workflows and files neither).
    pub(super) fn empty_view(&self) {
        self.view.clear();
        self.whole.set(false);
        self.forget_subs();
        self.workflows.borrow_mut().clear();
        self.files.borrow_mut().clear();
    }

    /// A replay cut short (stopped, failed): what was read back is only part of the
    /// conversation, so it goes; the next start reads it back whole instead of resuming over it.
    pub(super) fn drop_partial_replay(self: &Rc<Self>) {
        if self.replaying.replace(false) {
            self.empty_view();
            self.emit(Event::Files);
        }
    }

    pub(super) fn fail(self: &Rc<Self>, text: &str) {
        crate::log::debug!(format!("agent {}", self.id), "failed: {text}");
        // An unattended run ends with the agent (the failure is told as ever).
        if let Some(checking) = self.run.take().and_then(|r| r.checking) {
            checking.remove();
        }
        self.drop_partial_replay();
        self.end_autonomous(false);
        self.offer_retry(text);
        if let Some(conn) = self.conn.borrow_mut().take() {
            conn.stop();
        }
        self.ready.set(false);
        self.turn.set(false);
        let mut unsent: Vec<_> = self.queue.borrow_mut().drain(..).collect();
        // A command output placeholder is no message: its output stays for the next one.
        unsent.extend(self.waiting.borrow_mut().drain(..).filter(|(t, i, _)| !t.is_empty() || !i.is_empty()));
        self.show_waiting();
        self.restore_unsent(unsent);
        self.drop_questions("The agent stopped");
        self.view.crew_clear();
        self.set_status(Status::Failed);
        // Not logged in: a way to log in, in the tray (Claude Code's own login).
        let lower = text.to_lowercase();
        if ["not logged in", "log in", "/login", "authenticat", "unauthorized", "401", "credential", "api key"].iter().any(|w| lower.contains(w)) {
            let weak = Rc::downgrade(self);
            self.view.notice_action("Claude Code needs you to log in.", "Log in", Rc::new(move || {
                if let Some(agent) = weak.upgrade() {
                    agent.login();
                }
            }));
        }
        self.emit(Event::Failed(text.to_owned()));
    }

    /// Claude is at work without a prompt from loom (it went on by itself after a background
    /// task): shown as working until that turn ends (self_turn_ended).
    pub(super) fn note_activity(self: &Rc<Self>) {
        if self.replaying.get() || self.turn.get() {
            return;
        }
        if self.autonomous.get().is_none() {
            // Past an unattended run's cap, a turn Claude starts by itself is stopped.
            if self.run.borrow().as_ref().is_some_and(|r| r.capped && r.checking.is_none())
                && let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id())
            {
                conn.notify("session/cancel", json!({ "sessionId": session }));
                self.view.notice("Stopped a turn Claude began by itself: the run is at its turn cap.", "warning");
            }
            let now = Instant::now();
            self.autonomous.set(Some(now));
            // A turn of its own: what the last one was at is over.
            self.autonomous_since.set(phase::now());
            self.lull.set((phase::Lull::Api, phase::now())); self.thought.set(0); self.browsing.set(false);
            self.retry.take();
            self.compacting.take();
            self.refresh_status();
        }
        if let Some(timer) = self.quiet_timer.take() {
            timer.remove();
        }
        let weak = Rc::downgrade(self);
        // Only a fallback: the turn's end is said (self_turn_ended). A tool may run minutes
        // in between (a build, loom_wait), so quiet alone is no end.
        let timer = crate::rt::timeout_once(QUIET_END, move || {
            let Some(agent) = weak.upgrade() else { return };
            agent.quiet_timer.take();
            agent.end_autonomous(true);
        });
        *self.quiet_timer.borrow_mut() = Some(timer);
    }

    /// The self-started turn is over (`done`: it finished, rather than a prompt took over).
    pub(super) fn end_autonomous(self: &Rc<Self>, done: bool) {
        if let Some(timer) = self.quiet_timer.take() {
            timer.remove();
        }
        let Some(started) = self.autonomous.take() else { return };
        if done {
            self.last_took.set(started.elapsed().as_secs());
            self.last_cancelled.set(false);
            self.last_error.borrow_mut().take();
            self.view.turn_done(started.elapsed().as_secs(), &self.turn_files_shown());
            self.last_turn.set(Instant::now());
            self.note_shell_files();
            self.log_on_board();
            self.run_turn_ended();
            self.emit(Event::TurnEnded);
            self.done_owed.set(true);
            self.settle_done(true);
        }
        self.refresh_status();
    }

    /// Work Claude left going past a turn that it goes on from once it ends: background
    /// subagents and workflows. Not background commands: a dev server never ends.
    pub fn background_busy(&self) -> bool {
        self.workflow_running() || self.subs.borrow().iter().any(|s| s.ended.get().is_none() && s.state.borrow().as_deref() == Some("running"))
    }

    /// "Done", if owed and nothing is left going: at once at a turn's end (`now`); after a
    /// pause once background work has ended, since Claude usually goes on by itself then.
    pub(super) fn settle_done(self: &Rc<Self>, now: bool) {
        if let Some(timer) = self.owed_timer.take() {
            timer.remove();
        }
        let idle = |a: &Agent| !a.turn.get() && a.autonomous.get().is_none() && !a.background_busy();
        if !self.done_owed.get() || !idle(self) {
            self.refresh_status();
            return;
        }
        let say = |agent: &Rc<Agent>| {
            // Steps still to go wait (held by the usage brake, or for the usage limit's
            // continue): the work isn't over, nor is its run.
            if !agent.recipe.borrow().is_empty() {
                return agent.refresh_status();
            }
            agent.done_owed.set(false);
            // An unattended run's "done" waits for its check, and may stay quiet.
            if agent.run.borrow().as_ref().is_some_and(|r| r.checking.is_none()) {
                return agent.check_run();
            }
            agent.say_done(false);
        };
        if now {
            return say(self);
        }
        let weak = Rc::downgrade(self);
        let timer = crate::rt::timeout_once(SETTLE, move || {
            let Some(agent) = weak.upgrade() else { return };
            agent.owed_timer.take();
            if agent.done_owed.get() && idle(&agent) {
                say(&agent);
            }
        });
        *self.owed_timer.borrow_mut() = Some(timer);
    }

    /// "Done": marked unseen (unless in view) and announced; `quiet`: marked seen, only shown.
    pub(super) fn say_done(self: &Rc<Self>, quiet: bool) {
        if quiet {
            self.unseen.set(false);
        } else if !self.focused.get() {
            self.unseen.set(true);
        }
        self.refresh_status();
        self.emit(if quiet { Event::Changed } else { Event::Done });
    }

    /// /clear: this agent starts a new conversation (the old one stays in the history).
    pub fn clear_conversation(self: &Rc<Self>) {
        self.stop();
        self.stop_shell();
        // Nothing of the old conversation goes into the new one.
        self.context.borrow_mut().clear();
        self.files.borrow_mut().clear();
        self.emit(Event::Files);
        *self.session_id.borrow_mut() = None;
        if !self.named.get() {
            self.title.borrow_mut().clear();
        }
        self.empty_view();
        self.view.set_plan(&Value::Null);
        self.emit(Event::Session);
        self.start();
    }

    /// Lets it work in `dir` too (from the next start of its session: restarted now).
    pub fn add_dir(self: &Rc<Self>, dir: PathBuf) {
        if dir == self.cwd || self.dirs.borrow().contains(&dir) {
            return;
        }
        self.dirs.borrow_mut().push(dir.clone());
        self.view.notice(&format!("Claude may work in {} too.", dir.display()), "dim");
        self.emit(Event::Session);
        self.restart();
    }

    /// Runs Claude Code's login in the tray, then starts the agent again once it is done.
    pub(super) fn login(self: &Rc<Self>) {
        match self.jobs.run_named("login", "claude /login", true, Some(self.cwd.clone()), None) {
            Ok(job) => {
                self.view.show_job(job);
                // Once the login has worked, the agent starts again (one watch at a time).
                if let Some(old) = self.login_watch.take() {
                    old.remove();
                }
                let (weak, jobs) = (Rc::downgrade(self), self.jobs.clone());
                let watch = crate::rt::every(Duration::from_secs(1), move || {
                    let Some(agent) = weak.upgrade() else { return false };
                    let info = jobs.info(job);
                    if info.as_ref().is_some_and(|i| i.running) {
                        return true;
                    }
                    agent.login_watch.take();
                    // 0, or closed from the tray after logging in (killed): start again. A real
                    // failure (1–127) says so instead.
                    match info.and_then(|i| i.exit_code) {
                        Some(code) if (1..=127).contains(&code) => {
                            agent.view.notice("The login did not finish; Log in again when ready.", "dim");
                        }
                        _ => agent.restart(),
                    }
                    false
                });
                *self.login_watch.borrow_mut() = Some(watch);
            }
            Err(err) => self.view.notice(&err, "error"),
        }
    }

    /// Stops the process, keeping the session to resume. False (and nothing done) while busy.
    pub fn suspend(self: &Rc<Self>) -> bool {
        if self.is_busy() {
            return false;
        }
        self.stop();
        true
    }

    /// Stops the process, busy or not.
    pub fn stop(self: &Rc<Self>) {
        crate::log::debug!(format!("agent {}", self.id), "stop");
        if let Some(conn) = self.conn.borrow_mut().take() {
            conn.stop();
        }
        self.drop_partial_replay();
        self.end_autonomous(false);
        self.done_owed.set(false);
        if let Some(timer) = self.owed_timer.take() {
            timer.remove();
        }
        self.ready.set(false);
        self.turn.set(false);
        let mut unsent: Vec<_> = self.queue.borrow_mut().drain(..).collect();
        // A command output placeholder is no message: its output stays for the next one.
        unsent.extend(self.waiting.borrow_mut().drain(..).filter(|(t, i, _)| !t.is_empty() || !i.is_empty()));
        self.show_waiting();
        self.restore_unsent(unsent);
        self.drop_questions("Stopped");
        self.view.crew_clear();
        self.status.set(Status::Suspended);
        self.emit(Event::Changed);
    }
}
