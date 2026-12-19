//! An agent's shell: `!command`s the user runs in its folder, and what they wrote.

use super::*;

impl Agent {
    /// The files a shell command wrote this turn (`printf > x`, `sed -i`): the edit tools'
    /// diffs miss them, git doesn't (with when each was written: one changed before the turn
    /// and again in it counts too). Added once git has answered.
    pub(super) fn note_shell_files(self: &Rc<Self>) {
        let before = match self.turn_changes.replace(TurnChanges::None) {
            TurnChanges::Read(before) => before,
            TurnChanges::Reading => {
                *self.turn_changes.borrow_mut() = TurnChanges::ReadingEnded;
                return;
            }
            _ => return,
        };
        let Some(repo) = crate::repos::repo_of(&self.cwd) else { return };
        let weak = Rc::downgrade(self);
        crate::rt::spawn_local(async move {
            let Some((top, now)) = crate::rt::spawn_blocking(move || stamped(&repo)).await.ok().flatten() else { return };
            let Some(agent) = weak.upgrade() else { return };
            let new = shell_writes(&top, &before, &now);
            let mut files = agent.files.borrow_mut();
            let mut added = false;
            for (path, mark) in new {
                // this turn's, even one it wrote in an earlier turn too
                let mut turn = agent.turn_files.borrow_mut();
                if !turn.contains(&path) {
                    crate::aware::edited(&agent, &path);
                    turn.push(path.clone());
                    added = true;
                }
                drop(turn);
                if !files.iter().any(|(p, _)| *p == path) {
                    files.insert(0, (path, mark));
                    added = true;
                }
            }
            drop(files);
            if added {
                if let Some(run) = agent.run.borrow_mut().as_mut() {
                    run.saw(&agent.turn_files.borrow());
                }
                agent.view.turn_files(&agent.turn_files_shown());
                agent.log_on_board();
                agent.emit(Event::Files);
                // its count in `agents` too (the edit tools' files arrive before the turn's end)
                agent.emit(Event::Changed);
            }
        });
    }

    /// `!command`: runs it here, shows what it printed, and hands both to Claude with the
    /// next message.
    pub(super) fn shell(self: &Rc<Self>, command: String) {
        if self.shell_pid.get().is_some() {
            self.view.notice("A command is still running here (Esc stops it).", "dim");
            return;
        }
        let n = self.shells.get() + 1;
        self.shells.set(n);
        let id = format!("shell-{n}");
        self.view.tool(&json!({
            "toolCallId": id, "title": command, "kind": "shell",
            "status": "in_progress", "content": [{ "type": "terminal" }]
        }));
        self.view.open_tool(&id);
        // In this agent's scope and sandbox, as the jobs it runs: what it starts is placed
        // as the agent's, never as the CLI's.
        let program = crate::scope::wrap(&["bash".to_owned(), "-c".to_owned(), command.clone()], self.id);
        let mut shell = std::process::Command::new(&program[0]);
        shell
            .args(&program[1..])
            .current_dir(&self.cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .process_group(0);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("HERDR_") {
                shell.env_remove(name);
            }
        }
        if let Some(socket) = crate::control::current() {
            shell.env("LOOM_SOCKET", socket);
        }
        let mut child = match shell.spawn() {
            Ok(child) => child,
            Err(err) => {
                self.view.tool_output(&id, &format!("could not run it: {err}"));
                self.view.tool(&json!({ "toolCallId": id, "status": "failed" }));
                return;
            }
        };
        self.shell_pid.set(Some(child.id() as i32));
        self.shell_stopped.set(false);
        enum Out {
            Stdout(String),
            Stderr(String),
            Done(Option<i32>),
        }
        let (tx, rx) = async_channel::unbounded::<Out>();
        let readers: Vec<_> = [child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>)]
            .into_iter()
            .enumerate()
            .filter_map(|(i, stream)| {
                let mut stream = stream?;
                let tx = tx.clone();
                Some(std::thread::spawn(move || {
                    let mut buffer = [0u8; 8192];
                    // A character cut by a read waits for the rest of it (Persian is 2 bytes).
                    let mut carry: Vec<u8> = Vec::new();
                    while let Ok(n) = stream.read(&mut buffer) {
                        if n == 0 {
                            break;
                        }
                        carry.extend_from_slice(&buffer[..n]);
                        // Through each stray byte (shown as �), keeping only an incomplete last
                        // character for the next read.
                        let mut text = String::new();
                        let mut at = 0;
                        loop {
                            match std::str::from_utf8(&carry[at..]) {
                                Ok(rest) => {
                                    text.push_str(rest);
                                    at = carry.len();
                                    break;
                                }
                                Err(e) => {
                                    let valid = at + e.valid_up_to();
                                    text.push_str(std::str::from_utf8(&carry[at..valid]).unwrap_or_default());
                                    match e.error_len() {
                                        Some(bad) => {
                                            text.push('\u{fffd}');
                                            at = valid + bad;
                                        }
                                        None => {
                                            at = valid;
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        carry.drain(..at);
                        let _ = tx.send_blocking(if i == 0 { Out::Stdout(text) } else { Out::Stderr(text) });
                    }
                    if !carry.is_empty() {
                        let text = String::from_utf8_lossy(&carry).into_owned();
                        let _ = tx.send_blocking(if i == 0 { Out::Stdout(text) } else { Out::Stderr(text) });
                    }
                }))
            })
            .collect();
        std::thread::spawn(move || {
            for reader in readers {
                let _ = reader.join();
            }
            let code = child.wait().ok().and_then(|s| s.code());
            let _ = tx.send_blocking(Out::Done(code));
        });
        let weak = Rc::downgrade(self);
        crate::rt::spawn_local(async move {
            let (mut stdout, mut stderr) = (String::new(), String::new());
            while let Ok(out) = rx.recv().await {
                let Some(agent) = weak.upgrade() else { return };
                match out {
                    Out::Stdout(text) | Out::Stderr(text) if text.is_empty() => {}
                    Out::Stdout(text) => {
                        agent.view.tool_output(&id, &text.replace('\n', "\r\n"));
                        stdout.push_str(&text);
                    }
                    Out::Stderr(text) => {
                        agent.view.tool_output(&id, &text.replace('\n', "\r\n"));
                        stderr.push_str(&text);
                    }
                    Out::Done(code) => {
                        crate::log::debug!(format!("agent {}", agent.id), "! {command} ended: {code:?}, {} + {} bytes", stdout.len(), stderr.len());
                        agent.shell_pid.set(None);
                        agent.view.tool_exit(&id, code.map(i64::from));
                        let status = if code == Some(0) { "completed" } else { "failed" };
                        agent.view.tool(&json!({ "toolCallId": id, "status": status }));
                        agent.view.open_tool(&id);
                        let clip = |text: &str| -> String {
                            if text.chars().count() > 30_000 {
                                format!("{}\n[… cut, {} characters in all]", text.chars().take(30_000).collect::<String>(), text.chars().count())
                            } else {
                                text.trim_end().to_owned()
                            }
                        };
                        if agent.shell_stopped.take() {
                            agent.view.notice("Stopped: its output is not sent to Claude.", "dim");
                            return;
                        }
                        let stopped = if code.is_none() { "\n[stopped by the user]" } else { "" };
                        agent.context.borrow_mut().push(format!(
                            "<bash-input>{command}</bash-input>\n<bash-stdout>{}{stopped}</bash-stdout><bash-stderr>{}</bash-stderr>",
                            clip(&stdout),
                            clip(&stderr)
                        ));
                        // To Claude now; mid-turn, when the turn ends (with what else waits).
                        if agent.turn.get() && agent.ready.get() {
                            agent.waiting.borrow_mut().push((String::new(), Vec::new(), Vec::new()));
                            agent.show_waiting();
                        } else {
                            agent.queue.borrow_mut().push_back((String::new(), Vec::new(), Vec::new()));
                            if agent.ready.get() {
                                agent.send_next();
                            } else {
                                agent.start();
                            }
                        }
                        return;
                    }
                }
            }
        });
    }

    /// Esc while a `!command` runs: it stops (its whole process group).
    pub(super) fn stop_shell(self: &Rc<Self>) -> bool {
        let Some(pid) = self.shell_pid.get() else { return false };
        // Stopped (Esc, /clear): what it printed is not sent.
        self.shell_stopped.set(true);
        // SAFETY: plain kill(2) on the group the command leads.
        unsafe { libc::kill(-pid, libc::SIGTERM) };
        // What ignores SIGTERM gets SIGKILL after 3 s: the whole group, children that outlived
        // the shell too (a group id is not reused while any member lives). Not if another `!`
        // command started meanwhile, which could have got the freed pid.
        let (weak, run) = (Rc::downgrade(self), self.shells.get());
        let _ = crate::rt::timeout_once(Duration::from_secs(3), move || {
            if let Some(agent) = weak.upgrade()
                && agent.shells.get() == run
            {
                // SAFETY: as above.
                unsafe { libc::kill(-pid, libc::SIGKILL) };
            }
        });
        true
    }
}
