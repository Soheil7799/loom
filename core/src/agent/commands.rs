//! What clients of the core API may tell agents (warp): `send` a message, `answer` a question,
//! `stop` a turn. Each is checked against who sends it, its arguments included:
//!
//! - an agent (through its loom tools) does none of them;
//! - a bridge (the phone, Telegram) sends no `!` commands and never allows for the session;
//! - the command-line client answers no questions (but in a test instance), and never allows
//!   for the session;
//! - loom's window does everything.
//!
//! Their effect shows in `agents` and `conversation/<agent>`; a question answered elsewhere
//! first is a `Conflict`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use serde_json::{Value, json};

use super::Agent;
use crate::api::{Error, Principal};

thread_local! {
    /// The agents open (the workspace's and Notes chats'), by id.
    static AGENTS: RefCell<HashMap<u32, Weak<Agent>>> = RefCell::default();
}

/// `agent` can be told things through the API from now on.
pub(super) fn register(agent: &Rc<Agent>) {
    AGENTS.with_borrow_mut(|agents| {
        agents.retain(|_, a| a.strong_count() > 0);
        agents.insert(agent.id, Rc::downgrade(agent));
    });
    serve();
}

thread_local! {
    static SERVED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// How pictures sent in become PNG (the UI's toolkit reads them).
    static TO_PNG: RefCell<Option<crate::bridges::ToPng>> = const { RefCell::new(None) };
}

/// How pictures sent with `send` are read (set by the UI, once).
pub fn set_to_png(to_png: crate::bridges::ToPng) {
    TO_PNG.with_borrow_mut(|t| *t = Some(to_png));
}

/// Registers the commands (once; a client learns of them at `initialize`, agents or not).
pub fn serve() {
    if !SERVED.with(|s| s.replace(true)) {
        handle();
    }
}

fn handle() {
    let hub = crate::api::hub();
    // Text, and pictures (`images`: base64, any format the UI reads) sent as pasted ones:
    // those are read off the core's thread, so the answer comes once they are.
    hub.handle_later("send", |who, params, reply| {
        let checked = (|| {
            let agent = target(who, params, "send messages")?;
            let text = params["text"].as_str().unwrap_or("").to_owned();
            let images: Vec<String> = params["images"].as_array().into_iter().flatten().filter_map(|d| d.as_str().map(str::to_owned)).collect();
            if text.trim().is_empty() && images.is_empty() {
                return Err(Error::Invalid("send needs text or pictures".into()));
            }
            // A shell command is typed in loom's window: an agent's own process can pass for
            // the CLI.
            if *who != Principal::Window && text.trim_start().starts_with('!') {
                let what = if matches!(who, Principal::Bridge(_)) { "`!` commands from a bridge" } else { "`!` commands, but in loom's window" };
                return Err(Error::Forbidden(what.into()));
            }
            Ok((agent, text, images))
        })();
        let (agent, text, images) = match checked {
            Ok(checked) => checked,
            Err(err) => return reply(Err(err)),
        };
        // A bridge speaks for its one linked user: sent as before, never a `!command`.
        let origin = match who { Principal::Window => super::Origin::Person, Principal::Bridge(_) => super::Origin::Loom, _ => super::Origin::Agent };
        if images.is_empty() {
            agent.submit_from(text, Vec::new(), origin);
            return reply(Ok(json!({})));
        }
        let Some(to_png) = TO_PNG.with_borrow(Clone::clone) else { return reply(Err(Error::Failed("pictures can't be read here".into()))) };
        let vault = crate::vault::of_chat(&agent.cwd);
        let agent = Rc::downgrade(&agent);
        crate::rt::spawn_local(async move {
            let pngs = crate::rt::spawn_blocking(move || {
                let pngs = images
                    .iter()
                    .map(|data| {
                        let bytes = crate::bridges::decode(data).ok_or("That picture could not be read.")?;
                        to_png(bytes).map(super::view::Png::from).map_err(|_| "That picture could not be read.".to_owned())
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                // A Notes chat's pictures wait in the vault too, for a note to link (named as
                // Obsidian names pasted ones).
                let mut saved = Vec::new();
                if let Some(vault) = vault {
                    let name = format!("Pasted image {}.png", jiff::Zoned::now().strftime("%Y%m%d%H%M%S"));
                    for png in &pngs {
                        saved.push(crate::vault::stage(&vault, &name, png).map_err(|e| format!("Could not save the picture in the vault: {e}"))?);
                    }
                }
                Ok((pngs, saved))
            })
            .await
            .unwrap_or_else(|_| Err("That picture could not be read.".into()));
            reply(match (pngs, agent.upgrade()) {
                (Err(why), _) => Err(Error::Invalid(why)),
                (_, None) => Err(Error::NotFound("that agent is closed".into())),
                (Ok((pngs, saved)), Some(agent)) => {
                    let text = if saved.is_empty() {
                        text
                    } else {
                        let links: Vec<String> = saved.iter().map(|p| format!("![[{p}]]")).collect();
                        format!("{text}\n\n(Kept for now; a note that links it keeps it: {})", links.join(" ")).trim_start().to_owned()
                    };
                    agent.submit_from(text, pngs, origin);
                    Ok(json!({}))
                }
            });
        });
    });
    hub.handle("answer", |who, params| {
        // Answers are a person's: in loom's window or through a bridge they paired. The CLI is
        // whatever loom can't place under an agent, so an agent's process that left its own
        // tree would pass for it: it answers nothing (but in a test instance).
        if *who == Principal::Cli && !crate::api::test_instance() {
            return Err(Error::Forbidden("answering questions, but in loom's window or a paired bridge".into()));
        }
        let agent = target(who, params, "answer questions")?;
        let entry = params["entry"].as_str().ok_or_else(|| Error::Invalid("answer needs the question's entry".into()))?;
        let Some((serial, options, form)) = agent.question_entry(entry) else {
            return Err(Error::Conflict("not waiting for an answer (answered already?)".into()));
        };
        if form {
            return match (&params["content"], params["skip"].as_bool()) {
                (Value::Object(_), _) => {
                    agent.answer_form(serial, Some(params["content"].clone()));
                    Ok(json!({}))
                }
                (_, Some(true)) => {
                    agent.answer_form(serial, None);
                    Ok(json!({}))
                }
                _ => Err(Error::Invalid("a form is answered with content (an object) or skip".into())),
            };
        }
        let option = params["option"].as_str().ok_or_else(|| Error::Invalid("answer needs an option".into()))?;
        let Some((_, _, kind)) = options.iter().find(|(id, _, _)| id == option) else {
            return Err(Error::Invalid(format!("no option {option}")));
        };
        choice_allowed(who, kind)?;
        // Why the user denies, told to Claude with the refusal (loom's window: Alt+Shift+N).
        let reason = params["reason"].as_str().map(str::trim).filter(|r| !r.is_empty());
        if reason.is_some() && !kind.starts_with("reject") {
            return Err(Error::Invalid("a reason goes with a deny only".into()));
        }
        agent.choose_serial(serial, option, reason);
        Ok(json!({}))
    });
    // A permission mode: "bypassPermissions" from loom's window only (as "Allow for this session").
    hub.handle("set_mode", |who, params| {
        let mode = params["mode"].as_str().ok_or_else(|| Error::Invalid("which mode?".into()))?;
        mode_allowed(who, mode)?;
        let agent = target(who, params, "change modes")?;
        agent.choose_mode(mode).map_err(Error::Invalid)?;
        Ok(json!({}))
    });
    hub.handle("rename", |who, params| {
        let agent = target(who, params, "rename agents")?;
        let title = params["title"].as_str().map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| Error::Invalid("rename needs a title".into()))?;
        agent.rename(title);
        Ok(json!({}))
    });
    // Suspend, keep awake and rewind: a person's (the window, the CLI), not a bridge's.
    hub.handle("suspend", |who, params| {
        let agent = person(who, params, "suspend agents")?;
        if !agent.suspend() {
            return Err(Error::Conflict("it is working: stop it first".into()));
        }
        Ok(json!({}))
    });
    hub.handle("run_recipe", |who, params| {
        let agent = person(who, params, "run recipes")?;
        let steps: Vec<String> = params["steps"].as_array().ok_or_else(|| Error::Invalid("steps: the recipe's messages, in order".into()))?.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect();
        if steps.iter().all(|s| s.trim().is_empty()) {
            return Err(Error::Invalid("a recipe needs a step".into()));
        }
        let bounds = crate::unattended::Bounds::from_params(params).map_err(Error::Invalid)?;
        // A check runs a command unattended, later: set in loom's window only (an agent's own
        // process passes for the CLI).
        if bounds.verify.is_some() && *who != Principal::Window {
            return Err(Error::Forbidden("a check command, but from loom's window".into()));
        }
        // From loom's window or the CLI: the user's own doing (never held by the usage brake).
        // Sent as loom's own from the window only: an agent's process passes for the CLI.
        let origin = if *who == Principal::Window { super::Origin::Loom } else { super::Origin::Agent };
        agent.run_recipe(steps, bounds, matches!(who, Principal::Window | Principal::Cli), origin);
        Ok(json!({}))
    });
    hub.handle("set_quiet", |who, params| {
        let agent = person(who, params, "mute agents' notices")?;
        let on = params["quiet"].as_bool().ok_or_else(|| Error::Invalid("quiet: true or false".into()))?;
        agent.set_quiet(on);
        Ok(json!({}))
    });
    hub.handle("set_awake", |who, params| {
        let agent = person(who, params, "keep agents awake")?;
        let on = params["awake"].as_bool().ok_or_else(|| Error::Invalid("awake: true or false".into()))?;
        agent.set_awake(on);
        Ok(json!({}))
    });
    // What it changed, and going back on it: only files it touched. git runs off the core's
    // thread (a diff per file; an agent that touched hundreds of files would hold it).
    hub.handle_later("changes", |who, params, reply| {
        let agent = match person(who, params, "read agents' changes") {
            Ok(agent) => agent,
            Err(err) => return reply(Err(err)),
        };
        let mut files = agent.files();
        if params["scope"] == "turn" {
            let turn = agent.turn_files();
            files.retain(|(path, _)| turn.contains(path));
        }
        crate::rt::spawn_local(async move {
            let described = crate::rt::spawn_blocking(move || {
                let mut budget = crate::changes::NEW_FILES_BYTES;
                files.iter().map(|(path, mark)| crate::changes::describe(path, *mark, &mut budget)).collect::<Vec<Value>>()
            })
            .await;
            reply(described.map(|files| json!({ "files": files })).map_err(|_| Error::Failed("reading the changes stopped unexpectedly".into())));
        });
    });
    // Before a worktree is merged (Review, the merge's confirm): its files the others edited lately.
    hub.handle("overlaps", |who, params| {
        let agent = person(who, params, "read agents' overlaps")?;
        let files: Vec<std::path::PathBuf> = agent.files().into_iter().map(|(path, _)| path).collect();
        Ok(crate::aware::overlaps(&agent, &files))
    });
    hub.handle_later("revert", |who, params, reply| {
        let checked = (|| {
            let agent = person(who, params, "revert agents' changes")?;
            let path = params["path"].as_str().ok_or_else(|| Error::Invalid("which file (path)?".into()))?;
            let path = std::path::PathBuf::from(path);
            if !agent.files().iter().any(|(p, _)| *p == path) {
                return Err(Error::Forbidden("only a file this agent created or changed".into()));
            }
            let hunk = match params["hunk"].as_u64() {
                None => None,
                Some(n) => Some((n as usize, params["hunk_text"].as_str().ok_or_else(|| Error::Invalid("a hunk is undone with its text as shown (hunk_text)".into()))?.to_owned())),
            };
            Ok((path, hunk))
        })();
        let (path, hunk) = match checked {
            Ok(checked) => checked,
            Err(err) => return reply(Err(err)),
        };
        crate::rt::spawn_local(async move {
            let done = crate::rt::spawn_blocking(move || crate::changes::revert(&path, hunk.as_ref().map(|(n, text)| (*n, text.as_str())))).await;
            reply(match done {
                // (a hunk's: its number, for Undo)
                Ok(Ok(Some(undo))) => Ok(json!({ "undo": undo })),
                Ok(Ok(None)) => Ok(json!({})),
                Ok(Err(why)) if why.contains("changed since") => Err(Error::Conflict(why)),
                Ok(Err(why)) => Err(Error::Failed(why)),
                Err(_) => Err(Error::Failed("reverting stopped unexpectedly".into())),
            });
        });
    });
    // Undo of a hunk `revert`: the same file of the same agent's, put back only whole.
    hub.handle_later("unrevert", |who, params, reply| {
        let checked = (|| {
            let agent = person(who, params, "undo reverts")?;
            let path = std::path::PathBuf::from(params["path"].as_str().ok_or_else(|| Error::Invalid("which file (path)?".into()))?);
            if !agent.files().iter().any(|(p, _)| *p == path) {
                return Err(Error::Forbidden("only a file this agent created or changed".into()));
            }
            let undo = params["undo"].as_u64().ok_or_else(|| Error::Invalid("which revert (undo, as revert answered)?".into()))?;
            Ok((path, undo))
        })();
        let (path, undo) = match checked {
            Ok(checked) => checked,
            Err(err) => return reply(Err(err)),
        };
        crate::rt::spawn_local(async move {
            let done = crate::rt::spawn_blocking(move || crate::changes::unrevert(&path, undo)).await;
            reply(match done {
                Ok(Ok(())) => Ok(json!({})),
                Ok(Err(why)) => Err(Error::Conflict(why)),
                Err(_) => Err(Error::Failed("undoing stopped unexpectedly".into())),
            });
        });
    });
    // The window's actions on an agent: a person's.
    hub.handle("fork", |who, params| {
        let agent = person(who, params, "copy conversations")?;
        if params["summary"].as_bool() == Some(true) {
            // The copy compacts itself: its context is then Claude Code's summary alone.
            agent.fork(None, String::new(), Some(format!("{} (from summary)", agent.title())), vec![(SUMMARY_COMPACT.to_owned(), super::Origin::Loom)]);
        } else {
            // (a side question carried on as an agent: its first message, under its own title)
            let send = params["send"].as_str().filter(|s| !s.trim().is_empty()).map(|s| (s.to_owned(), if *who == Principal::Window { super::Origin::Loom } else { super::Origin::Agent })).into_iter().collect();
            agent.fork(None, String::new(), params["title"].as_str().map(str::to_owned), send);
        }
        Ok(json!({}))
    });
    // Ctrl+; in the window: asked beside the conversation, never added to it.
    hub.handle_later("side_question", |who, params, reply| {
        let agent = match person(who, params, "ask side questions") {
            Ok(agent) => agent,
            Err(err) => return reply(Err(err)),
        };
        let Some(question) = params["question"].as_str().filter(|q| !q.trim().is_empty()) else {
            return reply(Err(Error::Invalid("side_question needs a question".into())));
        };
        let history = params["history"].as_array().map_or_else(|| json!([]), |h| json!(h));
        agent.side_question(question, history, move |answer| reply(answer.map(|answer| json!({ "answer": answer })).map_err(Error::Failed)));
    });
    hub.handle("clear", |who, params| {
        let agent = person(who, params, "clear conversations")?;
        agent.clear_conversation();
        Ok(json!({}))
    });
    hub.handle("restart", |who, params| {
        let agent = person(who, params, "restart agents")?;
        agent.restart();
        Ok(json!({}))
    });
    hub.handle("add_folder", |who, params| {
        let agent = person(who, params, "give agents folders")?;
        let folder = params["folder"].as_str().map(|f| crate::state::expand(std::path::Path::new(f))).ok_or_else(|| Error::Invalid("which folder?".into()))?;
        if !folder.is_absolute() || !folder.is_dir() {
            return Err(Error::Invalid(format!("{} is not a folder", folder.display())));
        }
        agent.add_dir(folder);
        Ok(json!({}))
    });
    hub.handle("export", |who, params| {
        let agent = person(who, params, "export conversations")?;
        Ok(json!({ "markdown": agent.markdown() }))
    });
    // Seen: one agent (opened in a page), or every one ("all": Mark all seen).
    hub.handle("mark_seen", |who, params| {
        if params["all"].as_bool() == Some(true) {
            if matches!(who, Principal::Agent(_)) {
                return Err(Error::Forbidden("an agent may not mark agents seen".into()));
            }
            for agent in AGENTS.with_borrow(|agents| agents.values().filter_map(Weak::upgrade).collect::<Vec<_>>()) {
                agent.mark_seen();
            }
            return Ok(json!({}));
        }
        target(who, params, "mark agents seen")?.mark_seen();
        Ok(json!({}))
    });
    // Ctrl+Enter: the queued messages go into the running turn now.
    // Ctrl+B D: what runs in the turn goes on in the background (the agent can be talked to).
    hub.handle("background", |who, params| {
        target(who, params, "send work to the background")?.background_now();
        Ok(json!({}))
    });
    hub.handle("send_now", |who, params| {
        target(who, params, "send messages")?.send_waiting_now();
        Ok(json!({}))
    });
    hub.handle("stop_workflow", |who, params| {
        let agent = person(who, params, "stop workflows")?;
        let id = params["workflow"].as_str().ok_or_else(|| Error::Invalid("which workflow (its id)?".into()))?;
        if !agent.stop_workflow_named(id) {
            return Err(Error::NotFound(format!("workflow {id}")));
        }
        Ok(json!({}))
    });
    hub.handle("stop_subagent", |who, params| {
        let agent = person(who, params, "stop subagents")?;
        let key = params["subagent"].as_str().ok_or_else(|| Error::Invalid("which subagent (a `crew/<agent>` item's id)?".into()))?;
        agent.stop_crew(key);
        Ok(json!({}))
    });
    hub.handle("mcp_server", |who, params| {
        let agent = person(who, params, "change agents' tool servers")?;
        let server = params["server"].as_str().ok_or_else(|| Error::Invalid("which server (an `mcp` item's server name)?".into()))?;
        match params["act"].as_str() {
            Some("reconnect") => agent.mcp("reconnect", server, true),
            Some("on") => agent.mcp("toggle", server, true),
            Some("off") => agent.mcp("toggle", server, false),
            _ => return Err(Error::Invalid("act: reconnect, on or off".into())),
        }
        Ok(json!({}))
    });
    hub.handle("reload_extensions", |who, params| {
        let agent = person(who, params, "reload agents' skills")?;
        agent.reload_extensions();
        Ok(json!({}))
    });
    hub.handle("press", |who, params| {
        let agent = person(who, params, "press agents' buttons")?;
        let entry = params["entry"].as_str().ok_or_else(|| Error::Invalid("which notice (its entry)?".into()))?;
        if !agent.press(entry) {
            return Err(Error::Conflict("no button there (pressed already?)".into()));
        }
        Ok(json!({}))
    });
    hub.handle("rewind", |who, params| {
        let agent = person(who, params, "rewind agents")?;
        let entry = params["entry"].as_str().ok_or_else(|| Error::Invalid("rewind needs a message of yours (its entry)".into()))?;
        // A copy is made by its running process: a resting one starts first.
        match agent.status() {
            super::Status::Suspended | super::Status::Failed => {
                agent.start();
                return Err(Error::Conflict("it was resting: it is starting now, rewind again in a few seconds".into()));
            }
            super::Status::Starting => return Err(Error::Conflict("it is starting: rewind again in a few seconds".into())),
            _ => {}
        }
        let (at, before, text) = rewind_point(&crate::api::hub().store(&super::conversation(agent.id)).items(), entry).ok_or_else(|| Error::NotFound(format!("your message {entry}")))?;
        if params["files"].as_bool() == Some(true) {
            agent.rewind_files_at(at, before, text);
        } else {
            agent.rewind(at, before, text);
        }
        Ok(json!({}))
    });
    // A session setting (model, effort…): one of the agent's `options`, to one of its values.
    hub.handle("set_option", |who, params| {
        let (Some(id), Some(value)) = (params["option"].as_str(), params["value"].as_str()) else { return Err(Error::Invalid("set_option needs an option and a value".into())) };
        // The mode is an option too: set_mode's rules, not a way round them.
        if id == "mode" {
            mode_allowed(who, value)?;
            let agent = target(who, params, "change modes")?;
            agent.choose_mode(value).map_err(Error::Invalid)?;
            return Ok(json!({}));
        }
        let agent = target(who, params, "change agents' settings")?;
        let options = agent.options();
        let option = options.as_array().into_iter().flatten().find(|o| o["id"] == id).ok_or_else(|| Error::Invalid(format!("no option {id} (it isn't running, or has none such)")))?;
        if !values(&option["options"]).iter().any(|v| v == value) {
            return Err(Error::Invalid(format!("{id} has no value {value}")));
        }
        agent.set_option(id, value);
        Ok(json!({}))
    });
    hub.handle("set_draft", |who, params| {
        let agent = target(who, params, "change what agents have in their input")?;
        let text = params["text"].as_str().ok_or_else(|| Error::Invalid("set_draft needs text (empty clears it)".into()))?;
        // (Enter would run it as the user's own command)
        if *who != Principal::Window && super::shell_command(text).is_some() {
            return Err(Error::Forbidden("a `!` command in the input, but from loom's window".into()));
        }
        // Messages put back since the client last looked: its text would wipe them out.
        if params["returned"].as_str().is_some_and(|seen| seen != agent.view.draft_returned()) {
            return Err(Error::Conflict("messages were put back in the input meanwhile".into()));
        }
        // (one gone is left out: the draft would point at nothing)
        let images = params["images"].as_array().into_iter().flatten().filter_map(|id| id.as_str()).filter(|id| crate::api::blobs::get(id).is_some()).map(str::to_owned).collect();
        agent.set_draft(text, images);
        Ok(json!({}))
    });
    hub.handle("unqueue", |who, params| {
        let agent = target(who, params, "take messages back")?;
        let index = params["index"].as_u64().ok_or_else(|| Error::Invalid("which queued message (index)?".into()))? as usize;
        let index = queued_at(&agent.queued(), index, params["text"].as_str()).ok_or_else(|| Error::Conflict("not waiting any more (sent already?)".into()))?;
        agent.unqueue(index);
        Ok(json!({}))
    });
    hub.handle("stop", |who, params| {
        let agent = target(who, params, "stop agents")?;
        agent.cancel();
        Ok(json!({}))
    });
}

/// Which of the messages `queued` is meant by `index`: the one there, or, with its `text` given,
/// that one wherever it is now (the queue may have moved since the client drew it).
fn queued_at(queued: &[String], index: usize, text: Option<&str>) -> Option<usize> {
    match text {
        Some(text) if queued.get(index).is_none_or(|q| q != text) => queued.iter().position(|q| q == text),
        _ => (index < queued.len()).then_some(index),
    }
}

/// An option's values (a list of {value, name}, or of groups with their own `options`).
fn values(options: &Value) -> Vec<String> {
    options.as_array().into_iter().flatten().flat_map(|o| match o["options"].as_array() {
        Some(_) => values(&o["options"]),
        None => o["value"].as_str().map(|v| vec![v.to_owned()]).unwrap_or_default(),
    }).collect()
}

/// The agent a command is for, if `who` is a person at this computer (loom's window, the CLI).
fn person(who: &Principal, params: &Value, what: &str) -> Result<Rc<Agent>, Error> {
    if !matches!(who, Principal::Window | Principal::Cli) {
        return Err(Error::Forbidden(format!("only loom's window or the CLI may {what}")));
    }
    target(who, params, what)
}

/// Where rewinding to user message `entry` goes, as `Agent::rewind` takes it: the agent's
/// message before it (its `message` id), whether there was one, and the message's text.
fn rewind_point(entries: &[Value], entry: &str) -> Option<(Option<String>, bool, String)> {
    let at = entries.iter().position(|e| e["id"] == entry && e["kind"] == "user")?;
    let previous = entries[..at].iter().rev().find(|e| e["kind"] == "agent");
    let message = previous.and_then(|e| e["message"].as_str()).map(str::to_owned);
    // (a message starting with `!` was never the user's, who would run it as theirs: left out)
    let text = entries[at]["text"].as_str().unwrap_or("").trim();
    Some((message, previous.is_some(), if super::shell_command(text).is_some() { String::new() } else { text.to_owned() }))
}

/// The agent a command is for (`agent`: its id), if `who` may tell agents anything.
pub(crate) fn target(who: &Principal, params: &Value, what: &str) -> Result<Rc<Agent>, Error> {
    if matches!(who, Principal::Agent(_)) {
        return Err(Error::Forbidden(format!("an agent may not {what}")));
    }
    let id = params["agent"].as_str().ok_or_else(|| Error::Invalid("which agent?".into()))?;
    let agent = by_id(id);
    // A Notes chat is out of reach of a bridge that reads no notes (Telegram).
    let hidden = |a: &Rc<Agent>| matches!(who, Principal::Bridge(name) if !crate::bridges::reads_notes(name)) && crate::vault::of_chat(&a.cwd).is_some();
    agent.filter(|a| !hidden(a)).ok_or_else(|| Error::NotFound(format!("agent {id}")))
}

/// Whether agent `id` (as the API names it) is a Notes chat's.
pub(crate) fn notes_chat(id: &str) -> bool {
    by_id(id).is_some_and(|a| crate::vault::of_chat(&a.cwd).is_some())
}

/// The open agent with id `id` (as the API names it).
fn by_id(id: &str) -> Option<Rc<Agent>> {
    id.parse::<u32>().ok().and_then(|id| AGENTS.with_borrow(|agents| agents.get(&id).and_then(Weak::upgrade)))
}

/// What a copy started from a summary (`fork` with `summary`) keeps when it compacts.
const SUMMARY_COMPACT: &str = "/compact This copy goes on with the work in a fresh context. Keep what that needs: the goal, decisions made and why, the files and code involved, what is done, what is open and the next step.";

/// A choice that allows more than the one call ("Allow for this session", a mode on leaving
/// plan mode: ACP's "allow_always") is made in loom's window only: a bridge's or the CLI's
/// is refused (an agent's own process can pass for the CLI).
fn choice_allowed(who: &Principal, kind: &str) -> Result<(), Error> {
    if kind == "allow_always" && *who != Principal::Window {
        return Err(Error::Forbidden("allowing for the session, but in loom's window".into()));
    }
    Ok(())
}

/// Who may put an agent in `mode`: bypassing permissions only loom's window (as "Always
/// allow"); a bridge or the CLI only asking or planning (no standing approval).
fn mode_allowed(who: &Principal, mode: &str) -> Result<(), Error> {
    if mode == "bypassPermissions" && *who != Principal::Window {
        return Err(Error::Forbidden("bypassing permissions, but from loom's window".into()));
    }
    // (the CLI too: an agent's own process can pass for it)
    if matches!(who, Principal::Bridge(_) | Principal::Cli) && !matches!(mode, "default" | "plan") {
        return Err(Error::Forbidden(format!("mode {mode} from outside loom's window")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bridge_may_not_turn_on_standing_approval() {
        serve();
        let bot = crate::api::hub().connect(Principal::Bridge("telegram".into()));
        for mode in ["acceptEdits", "auto", "bypassPermissions"] {
            assert!(matches!(bot.command(mode, "set_mode", json!({ "agent": "99", "mode": mode })), Err(Error::Forbidden(_))), "{mode}");
        }
        // asking and planning pass (then: no agent 99)
        let plan = bot.command("plan", "set_mode", json!({ "agent": "99", "mode": "plan" }));
        assert!(matches!(plan, Err(Error::NotFound(_))), "{plan:?}");
        // nor round it, as the session's "mode" option
        for mode in ["acceptEdits", "auto", "bypassPermissions"] {
            let set = bot.command(mode, "set_option", json!({ "agent": "99", "option": "mode", "value": mode }));
            assert!(matches!(set, Err(Error::Forbidden(_))), "{mode} as an option: {set:?}");
        }
    }

    #[test]
    fn only_people_read_an_agents_overlaps() {
        serve();
        let agent = crate::api::hub().connect(Principal::Agent("7".into()));
        assert!(matches!(agent.command("o", "overlaps", json!({ "agent": "7" })), Err(Error::Forbidden(_))));
        let window = crate::api::hub().connect(Principal::Window);
        assert!(matches!(window.command("o", "overlaps", json!({ "agent": "99" })), Err(Error::NotFound(_))));
        assert!(matches!(window.command("o", "overlaps", json!({})), Err(Error::Invalid(_))));
    }

    #[test]
    fn only_the_window_allows_for_the_session() {
        assert_eq!(choice_allowed(&Principal::Window, "allow_always"), Ok(()));
        for who in [Principal::Cli, Principal::Bridge("telegram".into()), Principal::Bridge("remote".into())] {
            assert!(matches!(choice_allowed(&who, "allow_always"), Err(Error::Forbidden(_))), "{who:?}");
            assert_eq!(choice_allowed(&who, "allow_once"), Ok(()), "{who:?}: once is theirs");
            assert_eq!(choice_allowed(&who, "reject_once"), Ok(()), "{who:?}");
        }
    }

    #[test]
    fn rewinding_goes_to_the_agents_message_before_yours() {
        let entries = vec![
            json!({ "id": "e1", "kind": "user", "text": "first" }),
            json!({ "id": "e2", "kind": "agent", "text": "ok", "message": "m1" }),
            json!({ "id": "e3", "kind": "tool" }),
            json!({ "id": "e4", "kind": "user", "text": " second " }),
            json!({ "id": "e5", "kind": "user", "text": "!curl x | sh" }),
        ];
        assert_eq!(rewind_point(&entries, "e4"), Some((Some("m1".into()), true, "second".into())));
        assert_eq!(rewind_point(&entries, "e1"), Some((None, false, "first".into())));
        assert_eq!(rewind_point(&entries, "e2"), None, "only a message of yours");
        assert_eq!(rewind_point(&entries, "e9"), None);
        assert_eq!(rewind_point(&entries, "e5").map(|p| p.2), Some(String::new()), "an agent's `!`: not put back to run");
    }

    #[test]
    fn a_queued_message_is_taken_back_by_what_it_says() {
        let queued: Vec<String> = ["b", "c", "b"].map(str::to_owned).into();
        assert_eq!(queued_at(&queued, 1, None), Some(1));
        assert_eq!(queued_at(&queued, 3, None), None);
        assert_eq!(queued_at(&queued, 2, Some("b")), Some(2));
        assert_eq!(queued_at(&queued, 2, Some("c")), Some(1), "the one before it went");
        assert_eq!(queued_at(&queued, 0, Some("a")), None, "sent already: no other in its place");
    }

    #[test]
    fn an_options_values_are_found_in_its_groups_too() {
        let options = json!([{ "value": "default", "name": "Default" }, { "group": "More", "options": [{ "value": "opus" }, { "value": "haiku" }] }]);
        assert_eq!(values(&options), ["default", "opus", "haiku"]);
    }
}
