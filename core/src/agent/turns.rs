//! Turns: messages queued, steered and sent, unattended runs, usage-limit continues, cancel, modes.

use super::*;

impl Agent {
    /// Something waits to go with the next message (a `!command`'s output) or to be sent.
    pub fn has_pending(&self) -> bool {
        !self.context.borrow().is_empty() || !self.queue.borrow().is_empty() || !self.waiting.borrow().is_empty()
    }

    /// About to be suspended: first sums up the conversation (the prompt cache is still warm,
    /// so it costs little, and resuming reads the summary instead of everything), then rests.
    pub fn compact_then_rest(self: &Rc<Self>) {
        crate::log::debug!(format!("agent {}", self.id), "compacts before resting: {} tokens", self.view.context_used());
        self.resting.set(true);
        self.view.notice("Suspending: compacting the conversation first (open it and press Esc to keep it all).", "dim");
        self.queue.borrow_mut().push_back((REST_COMPACT.to_owned(), Vec::new(), vec![Origin::Loom]));
        self.send_next();
    }

    /// A recipe: its first step sent as a message (now, or when this turn ends), each next
    /// one when the turn before it ends; run within `bounds`. `by_hand`: the user started it
    /// (the usage brake never holds it), else an agent did. `origin`: how its steps go
    /// to Claude (loom's own from the window; an agent's from the CLI, which any agent can pass for).
    pub fn run_recipe(self: &Rc<Self>, steps: Vec<String>, bounds: Bounds, by_hand: bool, origin: Origin) {
        let mut steps: VecDeque<String> = steps.into_iter().filter(|s| !s.trim().is_empty()).collect();
        let Some(first) = steps.pop_front() else { return };
        self.drop_steps();
        *self.recipe.borrow_mut() = steps;
        self.start_run(bounds);
        self.recipe_by_hand.set(by_hand);
        self.recipe_origin.set(origin);
        self.submit_step(first);
    }

    /// A recipe's step: sent, or held while the plan's usage is over its brake (first of the
    /// steps to go).
    fn submit_step(self: &Rc<Self>, text: String) {
        if self.braked() {
            self.recipe.borrow_mut().push_front(text);
            return;
        }
        self.submit_from(text, Vec::new(), self.recipe_origin.get());
    }

    /// The plan's usage is over a brake (Settings) and this recipe isn't the user's own: its
    /// steps wait for the window's reset, said once when they start to.
    pub(super) fn braked(self: &Rc<Self>) -> bool {
        if self.recipe_by_hand.get() {
            return false;
        }
        let Some(brake) = crate::unattended::brake_now() else { return false };
        let at = brake.resets + 60;
        if self.held_until.replace(Some(at)).is_none() {
            crate::log::debug!(format!("agent {}", self.id), "held by the usage brake until {at}");
            if let Some(run) = self.run.borrow_mut().as_mut() {
                run.hold(true, crate::state::now() as i64);
            }
            let resumes = crate::schedule::local(at, "%a %H:%M");
            let text = format!("Paused: {}. {}'s run resumes at {resumes}, once it resets.", brake.describe(), self.title());
            self.guard_stop(&text, format!("unattended run paused by the usage brake: {}; it resumes at {resumes}", brake.describe()), false);
        }
        true
    }

    /// What comes next is an unattended run within `bounds` (none set: an ordinary one). It
    /// takes the place of one under way, as a new recipe takes the old one's steps.
    pub fn start_run(&self, bounds: Bounds) {
        // Its clock starts now: a first step sent into a running turn counts too.
        let new = bounds.is_set().then(|| {
            let mut run = Run::new(bounds);
            run.sent(crate::state::now() as i64);
            run
        });
        if let Some(checking) = self.run.replace(new).and_then(|old| old.checking) {
            checking.remove();
        }
    }

    /// An unattended run's turn ended: counted, with the files it changed; at its cap, the
    /// recipe's steps still to go are dropped.
    pub(super) fn run_turn_ended(self: &Rc<Self>) {
        let turns = {
            let mut run = self.run.borrow_mut();
            let Some(run) = run.as_mut().filter(|r| r.checking.is_none()) else { return };
            run.saw(&self.turn_files.borrow());
            if !run.turn_ended() {
                return;
            }
            run.turns
        };
        let dropped = self.drop_steps();
        self.guard_stop(&format!("The run reached its turn cap: stopped{}.", left_out(dropped)), format!("unattended run stopped at its turn cap ({turns} turns)"), false);
    }

    /// The recipe's steps still to go dropped (how many), and with them any hold of the usage
    /// brake on them (the run's clock going again).
    pub(super) fn drop_steps(&self) -> usize {
        if self.held_until.take().is_some()
            && let Some(run) = self.run.borrow_mut().as_mut()
        {
            run.hold(false, crate::state::now() as i64);
        }
        self.recipe.borrow_mut().drain(..).count()
    }

    /// A guardrail stopped or paused its unattended run: `notice` in the chat, `why` to the
    /// bridges (the Telegram bot says it, when on).
    /// `stops_turn`: it stops the turn under way too (its end isn't told again).
    pub(crate) fn guard_stop(self: &Rc<Self>, notice: &str, why: String, stops_turn: bool) {
        self.view.notice(notice, "warning");
        self.emit(Event::Guarded(why, stops_turn));
    }

    /// An unattended run past its time cap at `now` (Unix seconds) stops: its steps still to go
    /// dropped, its turn under way stopped (its end then checks and tells the run as ever).
    fn stop_if_time_up(self: &Rc<Self>, now: i64) {
        let Some(minutes) = self.run.borrow_mut().as_mut().and_then(|r| r.time_up(now).then_some(r.bounds.max_minutes).flatten()) else { return };
        let dropped = self.drop_steps();
        let working = self.turn.get() || self.autonomous.get().is_some();
        self.guard_stop(&format!("The run reached its time cap ({minutes} minutes): stopped{}.", left_out(dropped)), format!("unattended run stopped at its time cap ({minutes} minutes)"), working);
        if working {
            return self.interrupt();
        }
        // Nothing goes on past the cap: not the usage limit's continue, nor messages queued
        // for it (back in the input, as "Don't continue" does).
        self.continue_at.set(None);
        let queued: Vec<_> = self.queue.borrow_mut().drain(..).collect();
        if !queued.is_empty() {
            self.restore_unsent(queued);
        }
        // Work it left going: its end settles the run (settle_done). Else it ends now, "done"
        // said by its outcome alone.
        if !self.background_busy() {
            self.done_owed.set(false);
            self.check_run();
        }
    }

    /// Held by the usage brake: on each tick, held on while the brake holds (its resume time
    /// kept current), else let go and its next step sent.
    fn release_if_unbraked(self: &Rc<Self>, now: i64) {
        if self.held_until.get().is_none() {
            return;
        }
        if let Some(brake) = crate::unattended::brake_now().filter(|_| !self.recipe_by_hand.get()) {
            self.held_until.set(Some(brake.resets + 60));
            return;
        }
        self.held_until.set(None);
        if let Some(run) = self.run.borrow_mut().as_mut() {
            run.hold(false, now);
        }
        self.view.notice("The usage brake no longer holds the run: it goes on.", "dim");
        // A turn under way, or the usage limit's continue first: its turn's end sends the step.
        if self.turn.get() || self.continue_at.get().is_some() {
            return;
        }
        if self.ready.get() {
            return self.send_next();
        }
        let step = self.recipe.borrow_mut().pop_front();
        if let Some(step) = step {
            self.submit_step(step);
        }
    }

    /// An unattended run's last turn is over: its check runs in the tray (if it has one), then
    /// its outcome is told.
    pub(super) fn check_run(self: &Rc<Self>) {
        let Some(verify) = self.run.borrow().as_ref().map(|r| r.bounds.verify.clone()) else { return };
        let job = verify.map(|command| {
            self.view.notice(&format!("Checking the run: `{command}`, in the tray."), "dim");
            self.jobs.run_named(&format!("verify: {} ({})", self.title(), self.id), &command, true, Some(self.cwd.clone()), None)
        });
        let (weak, jobs) = (Rc::downgrade(self), self.jobs.clone());
        // A check that never ends (a test runner left watching) is stopped and said, not
        // waited on for ever.
        let deadline = Instant::now() + VERIFY_LONGEST;
        // Watched as the login is (the tray's events have their reader). The first look comes
        // a second on even with no check, so the files a shell command wrote (git, read in the
        // background) are counted before "nothing changed" is decided.
        let watch = crate::rt::every(Duration::from_secs(1), move || {
            let Some(agent) = weak.upgrade() else { return false };
            let checked = match &job {
                None => None,
                Some(Err(why)) => Some(Err(why.clone())),
                Some(Ok(id)) => match jobs.info(*id) {
                    Some(info) if info.running && Instant::now() < deadline => return true,
                    Some(info) if info.running => {
                        jobs.stop(*id);
                        Some(Err(format!("the check still ran after {} minutes: stopped", VERIFY_LONGEST.as_secs() / 60)))
                    }
                    info => Some(crate::unattended::checked(info.and_then(|i| i.exit_code))),
                },
            };
            agent.end_run(checked);
            false
        });
        if let Some(run) = self.run.borrow_mut().as_mut() {
            run.checking = Some(watch);
        }
    }

    /// An unattended run's outcome (`checked`: its check's): said in the chat and on its board
    /// card, then "done" told, or kept quiet when there is nothing to report.
    pub(super) fn end_run(self: &Rc<Self>, checked: Option<Result<(), String>>) {
        let Some(mut run) = self.run.take() else { return };
        run.saw(&self.turn_files.borrow());
        let outcome = run.outcome(checked.as_ref());
        if let Some(checked) = &checked {
            self.checked.set(Some(checked.is_ok()));
        }
        self.view.notice(&outcome.text, if outcome.failed { "error" } else { "dim" });
        crate::digest::note(self.id, self.session_id().as_deref(), crate::digest::Noted::Run { text: outcome.text.clone(), failed: outcome.failed });
        if let Some(session) = self.session_id()
            && let Err(err) = crate::board::note_run(&self.project, &session, self.card.get(), &outcome.text)
        {
            crate::log::debug!(format!("agent {}", self.id), "board: {err}");
        }
        // The user wrote meanwhile: that turn's own end says "done".
        if !self.turn.get() && self.autonomous.get().is_none() {
            self.say_done(outcome.quiet);
        }
    }

    /// A message, with images attached (PNG), no person wrote: never a `!` or `/` command.
    pub fn submit_with(self: &Rc<Self>, text: String, images: Vec<Png>) {
        self.submit_from(text, images, Origin::Agent);
    }

    /// A message, with images attached (PNG). Only a person's `!command` runs, here (in this
    /// agent's scope and sandbox); anything else goes to Claude as it is.
    pub fn submit_from(self: &Rc<Self>, text: String, images: Vec<Png>, origin: Origin) {
        // Told something after the usage limit stopped it: that goes on instead.
        self.continue_at.set(None);
        self.last_active.set(Instant::now());
        self.mark_used();
        // /clear: a fresh conversation in this place (the old one stays in the history).
        if images.is_empty() && text.trim() == "/clear" {
            self.clear_conversation();
            return;
        }
        if origin == Origin::Person
            && images.is_empty()
            && let Some(command) = shell_command(&text)
        {
            self.shell(command.to_owned());
            return;
        }
        // Claude is working: it waits for the turn to end, as in Claude Code (Ctrl+Enter sends
        // it in now).
        if self.turn.get() && self.ready.get() {
            crate::log::debug!(format!("agent {}", self.id), "queued for the turn's end: {} chars, {} images", text.len(), images.len());
            self.waiting.borrow_mut().push((text, images, vec![origin]));
            self.show_waiting();
            return;
        }
        // No name yet (Claude names it after its first turn): its first words meanwhile; not
        // a command's (/model).
        // (nor a message of loom's own, such as another agent's: "[loom] …")
        if self.title.borrow().is_empty() && !self.named.get() && !text.trim_start().starts_with('/') && !text.starts_with("[loom]") {
            let title = first_words(&text);
            if !title.is_empty() {
                *self.title.borrow_mut() = title;
                self.emit(Event::Session);
                self.emit(Event::Changed);
            }
        }
        self.recorded.message_starts();
        if !text.is_empty() {
            self.view.user(&text);
        }
        self.view.user_images(&images);
        if !self.ready.get() {
            self.queue.borrow_mut().push_back((text, images, vec![origin]));
            self.start();
            return;
        }
        self.queue.borrow_mut().push_back((text, images, vec![origin]));
        self.send_next();
    }

    /// The plan's usage limit stopped its turn: it goes on by itself a minute after the limit
    /// resets at `resets` (Unix seconds), unless Settings say not to; the notice can call it off.
    pub(super) fn continue_after(self: &Rc<Self>, resets: i64) {
        // A reset already past (a stale time) would only meet the limit again, over and over.
        if !crate::settings::get().continue_after_limit || resets <= crate::state::now() as i64 {
            return;
        }
        let at = resets + 60;
        self.continue_at.set(Some(at));
        let weak = Rc::downgrade(self);
        let text = format!("Usage limit reached: this agent continues at {}, once it resets.", crate::schedule::local(at, "%a %H:%M"));
        self.view.notice_choice(&text, "Don't continue", Rc::new(move || {
            // Only the wait this notice told of: a later one has a notice of its own.
            if let Some(agent) = weak.upgrade().filter(|a| a.continue_at.get() == Some(at)) {
                agent.continue_at.set(None);
                // What waited for the reset doesn't wait on: a recipe's steps end, messages
                // queued go back to the input (sent now, they would only fail on the limit).
                agent.drop_steps();
                let queued: Vec<_> = agent.queue.borrow_mut().drain(..).collect();
                if !queued.is_empty() {
                    agent.restore_unsent(queued);
                }
                agent.view.notice("It won't continue by itself.", "dim");
                // The steps that waited are gone: the run is over (its check, "done").
                agent.settle_done(true);
            }
        }));
    }

    /// Sends the message that continues a turn the usage limit stopped, once `now` (Unix
    /// seconds) is past its time; it wakes a suspended agent.
    pub fn continue_due(self: &Rc<Self>, now: i64) {
        self.stop_if_time_up(now);
        self.release_if_unbraked(now);
        if self.continue_at.get().is_some_and(|at| at <= now) {
            crate::log::debug!(format!("agent {}", self.id), "continues after the usage limit");
            self.submit_from(CONTINUE.to_owned(), Vec::new(), Origin::Loom);
        }
    }

    /// A message as prompt blocks: `!command` runs first (as Claude Code puts them before the
    /// message), then the images, then the text.
    pub(super) fn prompt_blocks(&self, text: &str, images: &[Png]) -> Vec<Value> {
        let mut prompt: Vec<Value> = self.context.borrow().iter().map(|c| json!({ "type": "text", "text": c })).collect();
        for png in images {
            prompt.push(json!({ "type": "image", "mimeType": "image/png", "data": data_encoding::BASE64.encode(png) }));
        }
        if !text.is_empty() || prompt.is_empty() {
            // Messages that waited together: a block each (read back, each is shown as itself).
            prompt.extend(text.split(APART).map(|part| json!({ "type": "text", "text": part })));
        }
        prompt
    }

    /// Sends a message into the turn that is running. If the turn ended meanwhile, it goes as
    /// a prompt of its own; if steering fails, it waits for the turn's end (nothing is lost).
    /// A message of this conversation, for the note agent (only with Notes on).
    pub(super) fn journal(&self, role: &str, text: &str) {
        if self.no_journal.get() {
            return;
        }
        if let Some(session) = self.session_id.borrow().as_deref() {
            crate::journal::append(session, role, &text.replace(APART, "\n\n"), &self.title(), &self.cwd);
        }
    }

    pub(super) fn steer(self: &Rc<Self>, (text, images, from): Outgoing) {
        let (Some(conn), Some(session)) = (self.conn.borrow().clone(), self.session_id.borrow().clone()) else {
            self.queue.borrow_mut().push_back((text, images, from));
            return;
        };
        let prompt = self.prompt_blocks(&text, &images);
        let weak = Rc::downgrade(self);
        let params = json!({ "sessionId": session, "prompt": prompt, "_meta": { "steering": { "idleBehavior": "promptRequired" }, "loom": { "from": wire(&from) } } });
        conn.request("_session/steering", params, move |result| {
            let Some(agent) = weak.upgrade() else { return };
            crate::log::debug!(format!("agent {}", agent.id), "steer: {result:?}");
            match result {
                Ok(answer) if answer["outcome"].as_str() == Some("promptRequired") => {
                    agent.queue.borrow_mut().push_back((text, images, from));
                    agent.send_next();
                }
                Ok(answer) => {
                    let sent_context = std::mem::take(&mut *agent.context.borrow_mut());
                    agent.journal("user", &text);
                    // Claude may not have taken it yet: it can be taken back until then (with
                    // its pictures and the command outputs that went with it).
                    if let Some(message) = answer["messageId"].as_str().map(str::to_owned) {
                        let weak = Rc::downgrade(&agent);
                        let back = (text.clone(), images.clone(), from.clone(), sent_context);
                        agent.view.notice_choice("Sent into the running turn.", "Take back", Rc::new(move || {
                            if let Some(agent) = weak.upgrade() {
                                agent.take_back(message.clone(), back.clone());
                            }
                        }));
                    }
                }
                Err(_) => {
                    agent.view.notice("Queued: sent when this turn ends.", "dim");
                    agent.queue.borrow_mut().push_back((text, images, from));
                    agent.send_next();
                }
            }
        });
    }

    /// What waits shown over the input.
    pub(super) fn show_waiting(self: &Rc<Self>) {
        self.emit(Event::Changed);
    }

    /// What waited for the turn, as one message, each message's text apart (APART: a prompt
    /// block each).
    pub(super) fn take_waiting(self: &Rc<Self>) -> Option<Outgoing> {
        let waiting: Vec<_> = self.waiting.borrow_mut().drain(..).collect();
        if waiting.is_empty() {
            return None;
        }
        self.show_waiting();
        let said = || waiting.iter().filter(|(t, ..)| !t.is_empty());
        let text = said().map(|(t, ..)| t.as_str()).collect::<Vec<_>>().join(APART);
        // Each part's writer, in step with the parts.
        let from = said().map(|(_, _, f)| f.first().copied().unwrap_or_default()).collect();
        // Sent as one, shown each as it came: another agent's message stays apart from the
        // user's (the view tells them apart).
        for (said, images, _) in &waiting {
            self.recorded.message_starts();
            if !said.is_empty() {
                self.view.user(said);
            }
            self.view.user_images(images);
        }
        let images: Vec<Png> = waiting.into_iter().flat_map(|(_, i, _)| i).collect();
        Some((text, images, from))
    }

    /// Ctrl+Enter: what waits goes into the running turn now (or as the next prompt).
    pub fn send_waiting_now(self: &Rc<Self>) {
        crate::log::debug!(format!("agent {}", self.id), "send now (Ctrl+Enter): {} waiting", self.waiting.borrow().len());
        let Some((text, images, from)) = self.take_waiting() else { return };
        // Nothing to say (a command output already went with an earlier message).
        if text.is_empty() && images.is_empty() && self.context.borrow().is_empty() {
            return;
        }
        if self.turn.get() && self.ready.get() {
            self.steer((text, images, from));
        } else {
            self.queue.borrow_mut().push_back((text, images, from));
            self.send_next();
        }
    }

    pub(super) fn send_next(self: &Rc<Self>) {
        if self.turn.get() || !self.ready.get() {
            return;
        }
        // The turn ended with messages waiting: they are next.
        if let Some(message) = self.take_waiting() {
            self.queue.borrow_mut().push_back(message);
        }
        // Then a recipe's next step, once nothing else waits.
        // (held while the plan's usage is over its brake)
        let step = if self.queue.borrow().is_empty() && !self.recipe.borrow().is_empty() && !self.braked() { self.recipe.borrow_mut().pop_front() } else { None };
        if let Some(step) = step {
            self.recorded.message_starts();
            self.view.user(&step);
            self.queue.borrow_mut().push_back((step, Vec::new(), vec![Origin::Loom]));
        }
        let Some((text, images, from)) = self.queue.borrow_mut().pop_front() else { return };
        // Nothing to say (a command's output already went with an earlier message).
        if text.is_empty() && images.is_empty() && self.context.borrow().is_empty() {
            self.send_next();
            return;
        }
        self.end_autonomous(false);
        let Some(conn) = self.conn.borrow().clone() else { return };
        let Some(session) = self.session_id.borrow().clone() else { return };
        self.turn.set(true);
        self.read_turn_changes();
        self.last_heard.set(phase::now());
        self.turn_since.set(phase::now());
        self.lull.set((phase::Lull::Api, phase::now())); self.thought.set(0); self.browsing.set(false); self.checking.take();
        self.retry.take();
        self.compacting.take();
        self.done_owed.set(false);
        if let Some(timer) = self.owed_timer.take() {
            timer.remove();
        }
        crate::log::debug!(format!("agent {}", self.id), "turn starts: {} chars, {} images, {} command outputs", text.len(), images.len(), self.context.borrow().len());
        let started = Instant::now();
        self.refresh_status();
        let weak = Rc::downgrade(self);
        let prompt = self.prompt_blocks(&text, &images);
        self.context.borrow_mut().clear();
        self.reply.borrow_mut().clear();
        self.wrote.set(false);
        self.turn_files.borrow_mut().clear();
        self.board_used.set(false);
        // Compacting before resting is loom's doing, not the conversation's.
        let quiet = self.resting.get();
        if !quiet {
            self.journal("user", &text);
        }
        conn.request(
            "session/prompt",
            json!({ "sessionId": session, "prompt": prompt, "_meta": { "loom": { "from": wire(&from) } } }),
            move |result| {
                let Some(agent) = weak.upgrade() else { return };
                crate::log::debug!(format!("agent {}", agent.id), "turn ends after {:.1}s: {}", started.elapsed().as_secs_f64(), match &result {
                    Ok(result) => result["stopReason"].as_str().unwrap_or("?").to_owned(),
                    Err(err) => format!("error {err}"),
                });
                agent.turn.set(false);
                agent.checking.take();
                let reply = agent.reply.take();
                if !quiet {
                    agent.journal("assistant", &reply);
                }
                // The process died with the turn: fail() has said so already.
                if agent.conn.borrow().is_none() {
                    return;
                }
                agent.last_active.set(Instant::now());
                // Files it changed can be undone back to its message (a provider that keeps
                // file checkpoints says which).
                let undo = match &result {
                    Ok(r) | Err(r) => r["_meta"]["loom"]["userMessageId"].as_str().map(str::to_owned),
                }
                .filter(|_| agent.wrote.get());
                let limit_resets = match &result {
                    Ok(r) | Err(r) => r["_meta"]["loom"]["limitResetsAt"].as_i64(),
                };
                match result {
                    Ok(result) => {
                        agent.last_cancelled.set(result["stopReason"].as_str() == Some("cancelled"));
                        agent.last_error.borrow_mut().take();
                        if result["stopReason"].as_str() == Some("cancelled") {
                            agent.view.notice("Stopped.", "dim");
                        } else if let Some(reason) = result["stopReason"].as_str().filter(|r| *r != "end_turn") {
                            agent.view.notice(&format!("Turn ended: {}", reason.replace('_', " ")), "dim");
                        }
                    }
                    Err(err) => {
                        agent.last_cancelled.set(false);
                        *agent.last_error.borrow_mut() = Some(message(&err));
                        agent.view.notice(&format!("Error: {}", message(&err)), "error");
                    }
                }
                // Stopped by the usage limit: it goes on once that resets (not a turn of
                // loom's own, nor one the user stopped).
                if let Some(resets) = limit_resets.filter(|_| !quiet && !agent.last_cancelled.get()) {
                    agent.continue_after(resets);
                }
                // Compacted (or not: it rests all the same, with the whole conversation),
                // unless it was opened or kept awake meanwhile.
                // Something came in meanwhile (a scheduled prompt, a message from another
                // agent): it is sent, and the agent stays awake.
                let came_in = !agent.queue.borrow().is_empty() || !agent.waiting.borrow().is_empty();
                if agent.resting.replace(false) && !agent.focused.get() && !agent.awake.get() && !came_in {
                    agent.recorded.transcript.borrow_mut().settle();
                    agent.refresh_status();
                    agent.suspend();
                    return;
                }
                agent.view.turn_done(started.elapsed().as_secs(), &agent.turn_files_shown());
                if let Some(message) = undo {
                    let weak = Rc::downgrade(&agent);
                    agent.view.turn_undo(Rc::new(move || {
                        if let Some(agent) = weak.upgrade() {
                            agent.undo_files(message.clone());
                        }
                    }));
                }
                agent.last_turn.set(Instant::now());
                agent.last_took.set(started.elapsed().as_secs());
                agent.mark_used();
                agent.note_shell_files();
                agent.log_on_board();
                agent.run_turn_ended();
                agent.emit(Event::TurnEnded);
                // a queued message goes first: "done" is for the end of all of it
                agent.done_owed.set(true);
                // Waiting for the limit to reset: what is queued (a recipe's next step, a
                // message) waits too, rather than failing on the limit one after another.
                if agent.continue_at.get().is_none() {
                    agent.send_next();
                }
                agent.settle_done(true);
            },
        );
    }

    pub fn cancel(self: &Rc<Self>) {
        crate::log::debug!(format!("agent {}", self.id), "cancel (turn: {}, queued: {}, waiting: {})", self.turn.get(), self.queue.borrow().len(), self.waiting.borrow().len());
        // A `!command` running stops too (Esc stops what is going on, whichever it is), and a
        // recipe's steps still to go.
        self.stop_shell();
        let held = self.held_until.get().is_some();
        let dropped = self.drop_steps();
        if held && dropped > 0 {
            self.view.notice(&format!("Dropped: {} held by the usage brake.", if dropped == 1 { "1 step".to_owned() } else { format!("{dropped} steps") }), "dim");
        }
        if let Some(run) = self.run.take() {
            if let Some(checking) = run.checking {
                checking.remove();
            }
            self.view.notice("The unattended run was stopped: not checked.", "dim");
        }
        if !self.turn.get() && self.autonomous.get().is_none() {
            // Still starting with a message to send: it is not sent (back in the input).
            let unsent: Vec<_> = self.queue.borrow_mut().drain(..).filter(|(t, i, _)| !t.is_empty() || !i.is_empty()).collect();
            self.restore_unsent(unsent);
            return;
        }
        let mut unsent: Vec<_> = self.queue.borrow_mut().drain(..).collect();
        // A command output placeholder is no message: its output stays for the next one.
        unsent.extend(self.waiting.borrow_mut().drain(..).filter(|(t, i, _)| !t.is_empty() || !i.is_empty()));
        self.show_waiting();
        self.restore_unsent(unsent);
        self.interrupt();
    }

    /// Stops the turn under way: its open questions answered as cancelled (as the protocol
    /// wants), then Claude told to stop.
    fn interrupt(self: &Rc<Self>) {
        let pending: Vec<Pending> = self.pending.borrow_mut().drain(..).collect();
        let conn = self.conn.borrow().clone();
        for question in pending {
            if let Some(conn) = &conn {
                let answer = if question.form.is_some() || question.url.is_some() { json!({ "action": "cancel" }) } else { json!({ "outcome": { "outcome": "cancelled" } }) };
                conn.respond(question.rpc, answer);
            }
            question.card.resolve("Cancelled");
        }
        if let (Some(conn), Some(session)) = (conn, self.session_id.borrow().clone()) {
            conn.notify("session/cancel", json!({ "sessionId": session }));
            // A provider that tells tasks' ends says which the interrupt ended.
            if !self.tasks.get() {
                self.workflows_ended_by_cancel();
            }
        }
        self.refresh_status();
    }

    /// Its permission mode now, and the ones it can take.
    pub fn modes(&self) -> (String, Vec<String>) {
        let modes = self.modes.borrow();
        // Resting, it hasn't said its modes yet: Claude Code's usual ones.
        let modes = if modes.is_empty() { RESTING_MODES.iter().map(|m| (*m).to_owned()).collect() } else { modes.clone() };
        (self.mode.borrow().clone(), modes)
    }

    /// It was granted more than its mode for this session ("Allow for this session").
    pub fn granted(&self) -> bool {
        self.granted.get()
    }

#[cfg(test)]
    pub(crate) fn grant(&self) {
        self.granted.set(true);
    }

    /// The mode a session of it starts in: its own, else Settings' default ("": Claude Code's).
    pub(super) fn start_mode(&self) -> String {
        self.chosen.borrow()["mode"].as_str().map(str::to_owned).unwrap_or_else(|| crate::settings::get().default_mode)
    }

    /// `mode` kept as the agent's own, with its other choices (Settings' default no longer
    /// applies to it).
    pub(super) fn keep_mode(self: &Rc<Self>, mode: &str) {
        {
            let mut chosen = self.chosen.borrow_mut();
            if !chosen.is_object() {
                *chosen = json!({});
            }
            chosen["mode"] = json!(mode);
        }
        // Saved soon (as any event but Changed is): a crash then would lose the pick.
        self.emit(Event::Chosen);
    }

    /// The user's pick of a mode: the agent's own from now on (asked of every session it
    /// starts), and the running session's now.
    pub fn choose_mode(self: &Rc<Self>, mode: &str) -> Result<(), String> {
        if !self.ready.get() || self.conn.borrow().is_none() || self.session_id.borrow().is_none() {
            if !self.modes().1.iter().any(|m| m == mode) {
                return Err(format!("no mode {mode}"));
            }
            self.keep_mode(mode);
            *self.mode.borrow_mut() = mode.to_owned();
            self.emit(Event::Changed);
            return Ok(());
        }
        if !self.modes.borrow().iter().any(|m| m == mode) {
            return Err(format!("no mode {mode} (it takes: {})", self.modes.borrow().join(", ")));
        }
        self.keep_mode(mode);
        self.set_mode(mode);
        Ok(())
    }
}

/// ", 2 steps left out" (none: nothing).
fn left_out(dropped: usize) -> String {
    match dropped {
        0 => String::new(),
        1 => ", 1 step left out".to_owned(),
        n => format!(", {n} steps left out"),
    }
}

/// Who wrote a message: only a person's may start a `!command`, and Claude Code is told which
/// words are its user's (`wire`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Origin {
    /// Typed in loom's window (or set there, as a schedule).
    Person,
    /// Words no person wrote (a schedule or brief an agent made, loom_tell, the CLI).
    #[default]
    Agent,
    /// loom's own steps (a recipe's, the `/compact` before a rest or a copy, going on after
    /// the usage limit) and a bridge's messages, its linked user's. Sent as they are, so a
    /// `/command` in them runs; never a `!command`.
    Loom,
}

/// Who wrote a message of parts from `from`, as loom tells Claude Code (`_meta.loom.from`):
/// "person", "agent" (no part a person's), "mixed" (an agent's part among others), "loom"
/// (loom's own, a person's with loom's, or pictures only).
pub fn wire(from: &[Origin]) -> &'static str {
    match from {
        [] => "loom",
        _ if from.iter().all(|f| *f == Origin::Person) => "person",
        _ if from.iter().all(|f| *f == Origin::Agent) => "agent",
        _ if from.contains(&Origin::Agent) => "mixed",
        _ => "loom",
    }
}

/// The command `text` runs as, if a person sends it (`!command`).
pub fn shell_command(text: &str) -> Option<&str> {
    text.trim_start().strip_prefix('!').map(str::trim).filter(|c| !c.is_empty())
}

#[cfg(test)]
mod tests {
    use super::Origin::{Agent, Loom, Person};

    #[test]
    fn a_message_is_an_agents_only_when_no_person_wrote_any_of_it() {
        let wire = super::wire;
        assert_eq!((wire(&[Person]), wire(&[Person, Person])), ("person", "person"));
        assert_eq!((wire(&[Agent]), wire(&[Agent, Agent])), ("agent", "agent"));
        assert_eq!((wire(&[Person, Agent]), wire(&[Loom, Agent])), ("mixed", "mixed"));
        assert_eq!((wire(&[Loom]), wire(&[Person, Loom]), wire(&[])), ("loom", "loom", "loom"));
    }
}
