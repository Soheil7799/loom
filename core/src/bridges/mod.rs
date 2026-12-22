//! Bridges: programs of their own that reach loom over its bridge socket (see docs/bridges.md).
//! The host side runs in the app; here are the client and the Telegram bridge itself.

use serde_json::{Value, json};

use crate::agent::Asking;

pub mod browse;
pub mod client;
pub mod host;
pub mod link;
pub mod remote;
pub mod telegram;

pub mod api;
pub use host::{Host, ToPng, decode, safe_name, state_of, watch};
pub use remote::{accept_device, pair, remote_program};

use crate::settings::Settings;

/// One bridge as loom's core sees it: all the host, the API and Settings need of it. A new
/// bridge implements this and is added to [`ALL`]; nothing else in loom's core changes.
/// What it may ask of loom is the bridge protocol (docs/bridges.md), the same for every one.
///
/// A bridge is off by default: [`Bridge::settings`] is None until the user switches it on in
/// loom's Settings, and loom's settings are all it is configured from (never env vars).
pub trait Bridge: Sync {
    /// `loom bridge <name>`, its API principal, its events' resource `bridge/<name>` and its
    /// item in the API's `bridges`.
    fn name(&self) -> &'static str;
    /// Its name as said to the user ("The {title} bridge stopped…").
    fn title(&self) -> &'static str;
    /// Done on every change of loom's settings, before [`Bridge::settings`] is read (the
    /// remote bridge makes its key here the first time it is switched on).
    fn prepare(&self, _s: &Settings) {}
    /// What it is started with (the `settings` of its stdin line, secrets included), made from
    /// loom's settings only; None: it is off and stays stopped. None for
    /// `Settings::default()`: off until the user switches it on.
    fn settings(&self, s: &Settings) -> Option<Value>;
    /// Its state in Settings while [`Bridge::settings`] is None: off, or why it can't start.
    fn off_state(&self, s: &Settings) -> Value;
    /// The settings keys whose change starts it again; a change to any other is a `settings`
    /// event to the running bridge.
    fn restarts_on(&self) -> &'static [&'static str];
    /// Whether it reaches loom's Notes chat and the notes vault (read-only).
    fn reads_notes(&self) -> bool {
        false
    }
    /// Whether `loom bridge <name>` runs it in loom, on the core's async loop; false: [`Bridge::run`]
    /// execs a program of its own and gets no loop.
    fn runs_in_loom(&self) -> bool {
        true
    }
    /// The process `loom bridge <name>` is: its exit code. `main_loop` runs the core's async
    /// loop (tokio's, set up by the caller if [`Bridge::runs_in_loom`]) until the process ends.
    fn run(&self, main_loop: Box<dyn FnOnce() + '_>) -> i32;
}

/// The bridges loom has.
pub static ALL: &[&dyn Bridge] = &[&telegram::Telegram, &remote::Remote];

/// Bridge `name`, if loom has one by that name.
pub fn find(name: &str) -> Option<&'static dyn Bridge> {
    ALL.iter().copied().find(|b| b.name() == name)
}

/// Whether bridge `name` reaches the Notes chat and the vault.
pub fn reads_notes(name: &str) -> bool {
    find(name).is_some_and(|b| b.reads_notes())
}

#[derive(Clone, Debug, PartialEq)]
pub enum Link {
    Off,
    NeedsToken,
    Connecting,
    /// `code`: no account linked yet, sending it proposes one. `candidate`: who sent it, to be
    /// linked by the user in loom (never by the bot itself). `problem`: the last message that
    /// could not be sent.
    Connected { bot: String, user: i64, code: Option<String>, candidate: Option<(i64, String)>, problem: Option<String> },
    Failed(String),
}

impl Link {
    pub fn to_json(&self) -> Value {
        match self {
            Link::Off => json!({ "state": "off" }),
            Link::NeedsToken => json!({ "state": "needs-token" }),
            Link::Connecting => json!({ "state": "connecting" }),
            Link::Connected { bot, user, code, candidate, problem } => json!({
                "state": "connected", "bot": bot, "user": user, "code": code, "candidate": candidate, "problem": problem,
            }),
            Link::Failed(why) => json!({ "state": "failed", "why": why }),
        }
    }

    pub fn from_json(v: &Value) -> Link {
        match v["state"].as_str().unwrap_or("") {
            "off" => Link::Off,
            "needs-token" => Link::NeedsToken,
            "connecting" => Link::Connecting,
            "connected" => Link::Connected {
                bot: v["bot"].as_str().unwrap_or("").to_owned(),
                user: v["user"].as_i64().unwrap_or(0),
                code: v["code"].as_str().map(str::to_owned),
                candidate: v["candidate"].as_array().map(|c| (c[0].as_i64().unwrap_or(0), c[1].as_str().unwrap_or("").to_owned())),
                problem: v["problem"].as_str().map(str::to_owned),
            },
            _ => Link::Failed(v["why"].as_str().unwrap_or("The Telegram bridge failed.").to_owned()),
        }
    }
}

/// Characters nobody can guess, or None when the system has no randomness to give (never a
/// weaker stand-in: these are tokens and pairing codes).
pub fn random(len: usize) -> Option<String> {
    const LETTERS: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    // Bytes from 248 up are thrown away: 248 is 8 × 31, so every letter stays as likely.
    let fair = 256 - 256 % LETTERS.len();
    let mut out = String::with_capacity(len);
    while out.len() < len {
        for b in random_bytes(len * 2)? {
            if (b as usize) < fair && out.len() < len {
                out.push(LETTERS[b as usize % LETTERS.len()] as char);
            }
        }
    }
    Some(out)
}

/// `len` random bytes as hex (a key: nothing weaker will do).
pub fn random_hex(len: usize) -> Option<String> {
    random_bytes(len).map(|bytes| bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// `len` bytes from the kernel's generator (getrandom(2), no file to open).
pub(crate) fn random_bytes(len: usize) -> Option<Vec<u8>> {
    let mut bytes = vec![0u8; len];
    let mut filled = 0;
    while filled < len {
        // SAFETY: the pointer and length stay inside `bytes`.
        let n = unsafe { libc::getrandom(bytes[filled..].as_mut_ptr().cast(), len - filled, 0) };
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return None;
        }
        filled += n as usize;
    }
    Some(bytes)
}

/// A question as a bridge got it.
pub fn asking_from(v: &Value) -> Asking {
    let strings = |v: &Value| v.as_array().into_iter().flatten().map(|s| s.as_str().unwrap_or("").to_owned()).collect::<Vec<_>>();
    Asking {
        title: v["title"].as_str().unwrap_or("").to_owned(),
        detail: v["detail"].as_str().map(str::to_owned),
        options: v["options"].as_array().into_iter().flatten().map(|o| (o[0].as_str().unwrap_or("").to_owned(), o[1].as_str().unwrap_or("").to_owned())).collect(),
        fields: v["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|f| (f[0].as_str().unwrap_or("").to_owned(), strings(&f[1]), f[2].as_bool().unwrap_or(false), f[3].as_array().into_iter().flatten().map(|b| b.as_bool().unwrap_or(false)).collect()))
            .collect(),
        is_form: v["is_form"].as_bool().unwrap_or(false),
        writable: v["writable"].as_bool().unwrap_or(false),
        summary: v["summary"].as_str().unwrap_or("").to_owned(),
        blank: v["blank"].as_bool().unwrap_or(false),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn codes_are_as_long_as_asked_and_of_the_letters_only() {
        let code = super::random(40).unwrap();
        assert_eq!(code.chars().count(), 40);
        assert!(code.chars().all(|c| "abcdefghjkmnpqrstuvwxyz23456789".contains(c)), "{code}");
        assert_eq!(super::random_hex(16).unwrap().len(), 32);
    }

    #[test]
    fn each_bridge_is_found_by_its_own_name_and_only_remote_reads_notes() {
        let names: Vec<_> = super::ALL.iter().map(|b| b.name()).collect();
        assert_eq!(names, ["telegram", "remote"]);
        for name in names {
            assert_eq!(super::find(name).map(|b| b.name()), Some(name));
        }
        assert!(super::find("other").is_none());
        assert!(super::reads_notes("remote") && !super::reads_notes("telegram") && !super::reads_notes("other"));
    }

    #[test]
    fn every_bridge_is_off_by_default() {
        assert!(super::ALL.iter().all(|b| b.settings(&crate::settings::Settings::default()).is_none()));
    }
}
