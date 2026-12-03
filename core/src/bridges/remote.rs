//! The remote bridge, loom's side: its settings, its key, pairing a device. The bridge itself is
//! `loom-remote bridge`, a program of its own beside loom (it brings iroh; loom doesn't).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use serde_json::{Value, json};

use super::{Bridge, random, random_hex};
use crate::settings::Settings;

/// How long a pairing code shown in Settings stays good.
const PAIRING: Duration = Duration::from_secs(600);

thread_local! {
    /// The code Settings shows to pair a device, while it shows one.
    static CODE: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub struct Remote;

impl Bridge for Remote {
    fn name(&self) -> &'static str {
        "remote"
    }

    fn title(&self) -> &'static str {
        "remote"
    }

    fn prepare(&self, s: &Settings) {
        // Its key, made the first time it is switched on (saved, then applied).
        if s.remote_enabled && s.remote_key.is_empty()
            && let Some(key) = random_hex(32)
        {
            crate::rt::idle_once(move || crate::settings::update(|s| s.remote_key = key));
        }
        if !s.remote_enabled {
            CODE.with(|c| *c.borrow_mut() = None);
        }
    }

    fn settings(&self, s: &Settings) -> Option<Value> {
        (s.remote_enabled && !s.remote_key.is_empty() && remote_program().is_some()).then(|| {
            json!({
                "key": s.remote_key,
                "relay": s.remote_relay.trim(),
                "devices": s.remote_devices.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>(),
                "pairing": CODE.with(|c| c.borrow().clone()),
                "debug": s.debug_log,
            })
        })
    }

    fn off_state(&self, s: &Settings) -> Value {
        if !s.remote_enabled {
            json!({ "state": "off" })
        } else if remote_program().is_none() {
            json!({ "state": "failed", "why": "loom-remote is not installed beside loom." })
        } else if s.remote_key.is_empty() {
            json!({ "state": "failed", "why": "No key could be made (/dev/urandom can't be read)." })
        } else {
            json!({ "state": "off" })
        }
    }

    /// Its endpoint is made from its key and relay.
    fn restarts_on(&self) -> &'static [&'static str] {
        &["key", "relay"]
    }

    /// The phone's Vault tab.
    fn reads_notes(&self) -> bool {
        true
    }

    fn run(&self, _main_loop: Box<dyn FnOnce() + '_>) -> i32 {
        use std::os::unix::process::CommandExt;
        let Some(program) = remote_program() else {
            eprintln!("loom bridge remote: loom-remote is not installed beside loom");
            return 2;
        };
        let err = std::process::Command::new(program).arg("bridge").exec();
        eprintln!("loom bridge remote: {err}");
        1
    }
}

/// The remote bridge's program, `loom-remote` beside loom.
pub fn remote_program() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?.with_file_name("loom-remote");
    program.is_file().then_some(program)
}

/// Device `id` (`name`) let in, and pairing closed (Settings' Accept, the API's pair_confirm).
pub fn accept_device(id: &str, name: &str) {
    crate::settings::update(|s| {
        if !s.remote_devices.iter().any(|(d, _)| d == id) {
            s.remote_devices.push((id.to_owned(), name.to_owned()));
        }
    });
    pair(false);
}

/// Opens pairing (a new code for Settings to show) or closes it.
pub fn pair(open: bool) {
    let Some(host) = super::host::current() else { return };
    let code = if open { random(12) } else { None };
    if open && code.is_none() {
        eprintln!("loom: no randomness for a pairing code; pairing stays closed");
    }
    CODE.with(|c| *c.borrow_mut() = code.clone());
    host.apply(&crate::settings::get());
    if let Some(code) = code {
        let weak = Rc::downgrade(&host);
        let _ = crate::rt::timeout_once(PAIRING, move || {
            if weak.upgrade().is_some() && CODE.with(|c| c.borrow().as_deref() == Some(code.as_str())) {
                pair(false);
            }
        });
    }
}
