//! The audit log: every command that came through the API socket (who, from which process,
//! what, and how it ended), one JSON object per line in the state folder
//! (`audit.jsonl`, or `audit-<suffix>.jsonl` for another app id). Never sent anywhere; read
//! it to see after the fact what any client, an agent that got loose included, asked of loom.

use std::cell::RefCell;
use std::io::Write;
use std::path::PathBuf;

use serde_json::{Value, json};

thread_local! {
    static FILE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Longest parameters kept per line (a long prompt is cut).
const PARAMS: usize = 2000;

/// Where this app id's log goes (call once, at start).
pub fn init(app_id: &str) {
    let name = crate::state::suffix(app_id).map_or("audit.jsonl".to_owned(), |s| format!("audit-{s}.jsonl"));
    FILE.with(|f| *f.borrow_mut() = Some(crate::state::dir().join(name)));
}

/// Past this, the log moves to `<name>.1` (one kept) and starts again.
const ROTATE: u64 = 10 << 20;

/// Writes one command: `peer` (who and which process), `method`, its `params`, its outcome.
/// Written by a thread of its own (never on the core's), in order.
pub fn record(peer: &Value, method: &str, params: &Value, outcome: Result<(), String>) {
    let Some(path) = FILE.with(|f| f.borrow().clone()) else { return };
    let mut params = kept(method, params).to_string();
    if params.len() > PARAMS {
        let mut cut = PARAMS;
        while !params.is_char_boundary(cut) {
            cut -= 1;
        }
        params.truncate(cut);
        params.push('…');
    }
    let line = json!({
        "time": crate::api::time(jiff::Timestamp::now().as_second()),
        "peer": peer,
        "method": method,
        "params": params,
        "ok": outcome.is_ok(),
        "error": outcome.err(),
    });
    append(path, line.to_string());
}

/// What the log keeps of `method`'s `params`: the secret settings, a pairing ticket and a
/// Telegram link code (whoever reads the log could pair or link first) blanked.
fn kept<'a>(method: &str, params: &'a Value) -> std::borrow::Cow<'a, Value> {
    use std::borrow::Cow;
    // A bridge's state: Telegram's as it is, the remote bridge's through `bridge`.
    let state = match method {
        "set_settings" => return Cow::Owned(crate::settings::redacted(params)),
        "bridge_state" => None,
        "bridge" if params["method"] == "state" => Some("params"),
        _ => return Cow::Borrowed(params),
    };
    let mut params = params.clone();
    let fields = match state {
        Some(key) => params.get_mut(key),
        None => Some(&mut params),
    };
    for (key, value) in fields.and_then(Value::as_object_mut).into_iter().flatten() {
        if matches!(key.as_str(), "ticket" | "code") && !value.is_null() {
            *value = json!("…");
        }
    }
    Cow::Owned(params)
}

/// Appends `line` to the log at `path` (rotated past `ROTATE`), from the writer's thread.
pub(crate) fn append(path: PathBuf, line: String) {
    let _ = writer().send((path, line));
}

fn writer() -> std::sync::mpsc::Sender<(PathBuf, String)> {
    static WRITER: std::sync::OnceLock<std::sync::Mutex<std::sync::mpsc::Sender<(PathBuf, String)>>> = std::sync::OnceLock::new();
    WRITER
        .get_or_init(|| {
            let (tx, rx) = std::sync::mpsc::channel::<(PathBuf, String)>();
            std::thread::spawn(move || {
                for (path, line) in rx {
                    write(&path, &line);
                }
            });
            std::sync::Mutex::new(tx)
        })
        .lock()
        .unwrap()
        .clone()
}

fn write(path: &std::path::Path, line: &str) {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() > ROTATE) {
        let _ = std::fs::rename(path, path.with_extension("jsonl.1"));
    }
    let file = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path);
    if let Ok(mut file) = file {
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
        let _ = writeln!(file, "{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_audit_log_never_keeps_a_secret() {
        let settings = json!({ "changes": { "telegram_token": "1:abc", "stt_key": "k2", "idle_minutes": 5 }, "list": [{ "sttKey": "k3" }] });
        let logged = kept("set_settings", &settings).to_string();
        assert!(!["1:abc", "k2", "k3"].iter().any(|s| logged.contains(s)), "{logged}");
        assert_eq!(kept("set_settings", &settings)["changes"]["idle_minutes"], 5, "the rest kept");
        let telegram = kept("bridge_state", &json!({ "state": "connected", "code": "c0de", "bot": "b" })).to_string();
        let remote = kept("bridge", &json!({ "method": "state", "params": { "state": "online", "ticket": "loom:t1ck" } })).to_string();
        assert!(!telegram.contains("c0de") && telegram.contains("\"b\"") && !remote.contains("t1ck"), "{telegram} {remote}");
        // Anything else as it is (no copy: pictures can be large).
        let send = json!({ "agent": "1", "text": "code" });
        assert!(matches!(kept("send", &send), std::borrow::Cow::Borrowed(_)));
    }
}
