//! The remote bridge, loom's side: its settings, its key, pairing a device. The bridge itself is
//! `loom-remote bridge`, a program of its own beside loom (it brings iroh; loom doesn't).

use std::cell::RefCell;
use std::path::PathBuf;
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
            // Only if still keyless: two applies before idle must not make two keys (a new node id).
            crate::rt::idle_once(move || {
                crate::settings::update(|s| {
                    if s.remote_key.is_empty() {
                        s.remote_key = key;
                    }
                })
            });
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
        } else {
            // On, installed, yet off: only its key can be missing.
            json!({ "state": "failed", "why": "No key could be made (/dev/urandom can't be read)." })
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

    fn runs_in_loom(&self) -> bool {
        false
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
    let code = if open { random(12) } else { None };
    if open && code.is_none() {
        eprintln!("loom: no randomness for a pairing code; pairing stays closed");
    }
    CODE.with(|c| *c.borrow_mut() = code.clone());
    if let Some(host) = super::host::current() {
        host.apply(&crate::settings::get());
    }
    if let Some(code) = code {
        // Closed when it expires, whichever host is attached by then (the code outlives a host).
        let _ = crate::rt::timeout_once(PAIRING, move || {
            if CODE.with(|c| c.borrow().as_deref() == Some(code.as_str())) {
                pair(false);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::{Bridge, CODE, Remote};

    type Timer = Box<dyn FnOnce()>;

    fn pairing() -> bool {
        CODE.with(|c| c.borrow().is_some())
    }

    #[test]
    fn pairing_closes_when_it_expires_or_a_device_is_accepted() {
        let timers: Rc<RefCell<Vec<Timer>>> = Rc::default();
        let kept = timers.clone();
        crate::rt::set_host(|_| {}, move |_, f| kept.borrow_mut().push(f));
        super::pair(true);
        assert!(pairing());
        let expire = timers.borrow_mut().pop().unwrap();
        expire();
        assert!(!pairing(), "closed when it expires");

        super::pair(true);
        let old = timers.borrow_mut().pop().unwrap();
        super::pair(false);
        super::pair(true);
        let current = CODE.with(|c| c.borrow().clone());
        old();
        assert_eq!(CODE.with(|c| c.borrow().clone()), current, "an older code's expiry leaves a newer one open");

        super::accept_device("node1", "phone");
        assert!(!pairing(), "closed when a device is let in");
        assert_eq!(crate::settings::get().remote_devices, [("node1".to_owned(), "phone".to_owned())]);
    }

    #[test]
    fn off_states_say_why() {
        let mut s = crate::settings::Settings::default();
        assert_eq!(Remote.off_state(&s)["state"], "off");
        s.remote_enabled = true;
        assert_eq!(Remote.off_state(&s)["state"], "failed");
    }
}
