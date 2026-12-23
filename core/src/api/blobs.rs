//! Large things (pictures) kept apart from the state (research/core-api §4): an entry names a
//! blob by id, and a client fetches it once (`blob {id}` → `{data}`, base64). Ids are opaque:
//! the same bytes always get the same one. Kept in memory up to `KEEP`, the oldest dropped
//! first (a client that asks for one gone gets `NotFound`, and draws a placeholder). Those of
//! messages not sent yet are files too (`keep`), so they outlive the memory and loomd.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;

use super::{Error, Principal, wire};

/// How many bytes of blobs are kept.
const KEEP: usize = 128 << 20;

type Blob = Arc<[u8]>;

thread_local! {
    static BLOBS: RefCell<VecDeque<(String, Blob)>> = RefCell::default();
    /// Where `keep` keeps them (`kept_in`).
    static KEPT: RefCell<Option<PathBuf>> = RefCell::default();
}

/// Keeps `bytes`: their id.
pub fn put(bytes: Blob) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    let id = format!("{:016x}-{}", hasher.finish(), bytes.len());
    BLOBS.with_borrow_mut(|blobs| {
        if blobs.iter().any(|(had, _)| *had == id) {
            return;
        }
        blobs.push_back((id.clone(), bytes));
        let mut total: usize = blobs.iter().map(|(_, b)| b.len()).sum();
        while total > KEEP && blobs.len() > 1 {
            if let Some((_, gone)) = blobs.pop_front() {
                total -= gone.len();
            }
        }
    });
    serve();
    id
}

/// Registers the `blob` command (once; clients learn of it at `initialize`).
pub fn serve() {
    if !SERVED.with(|served| served.replace(true)) {
        super::hub().handle("blob", |who, params| {
            if matches!(who, Principal::Agent(_)) {
                return Err(Error::Forbidden("blobs".into()));
            }
            let id = params["id"].as_str().ok_or_else(|| Error::Invalid("which blob?".into()))?;
            let bytes = get(id).ok_or_else(|| Error::NotFound(format!("blob {id}")))?;
            Ok(json!({ "data": wire::base64(&bytes) }))
        });
        super::hub().handle("keep_picture", |who, params| {
            if *who != Principal::Window {
                return Err(Error::Forbidden("pictures of messages not sent yet".into()));
            }
            let bytes = params["data"].as_str().map(wire::bytes_of).filter(|b| !b.is_empty()).ok_or_else(|| Error::Invalid("keep_picture needs data".into()))?;
            Ok(json!({ "id": put(bytes.into()) }))
        });
    }
}

thread_local! {
    static SERVED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The bytes kept as `id`, if they still are.
pub fn get(id: &str) -> Option<Blob> {
    BLOBS.with_borrow(|blobs| blobs.iter().find(|(had, _)| had == id).map(|(_, b)| b.clone())).or_else(|| {
        let file = KEPT.with_borrow(|dir| dir.as_ref().filter(|_| is_id(id)).map(|dir| dir.join(id)))?;
        std::fs::read(file).ok().map(Blob::from)
    })
}

/// An id as `put` makes them. Clients send them and they name files: nothing else may.
fn is_id(id: &str) -> bool {
    id.split_once('-').is_some_and(|(hash, len)| hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && !len.is_empty() && len.bytes().all(|b| b.is_ascii_digit()))
}

/// The files `keep` made are in `dir`: read from there from now on.
pub fn kept_in(dir: PathBuf) {
    KEPT.set(Some(dir));
}

/// The blobs `ids` kept as files in `dir`, for the user alone; the others there deleted.
pub fn keep(dir: &Path, ids: &[&str]) {
    for id in ids.iter().filter(|id| is_id(id) && !dir.join(id).exists()) {
        if let Some(Err(e)) = get(id).map(|bytes| crate::state::write_private(&dir.join(id), &bytes)) {
            crate::log::error("drafts", &e);
        }
    }
    for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        // (what a crash left of a file being written too: `.<id>.…`)
        if !file.file_name().to_str().is_some_and(|name| ids.contains(&name)) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_bytes_are_kept_once_and_fetched_by_id() {
        let a = put(Blob::from(&b"picture"[..]));
        assert_eq!(put(Blob::from(&b"picture"[..])), a);
        assert_ne!(put(Blob::from(&b"another"[..])), a);
        assert_eq!(get(&a).as_deref(), Some(&b"picture"[..]));
        let window = super::super::hub().connect(Principal::Window);
        assert_eq!(window.command("b1", "blob", json!({ "id": a })), Ok(json!({ "data": "cGljdHVyZQ==" })));
        assert_eq!(window.command("b3", "keep_picture", json!({ "data": "cGljdHVyZQ==" })), Ok(json!({ "id": a })));
        assert!(window.command("b4", "keep_picture", json!({ "data": "" })).is_err());
        assert!(matches!(window.command("b2", "blob", json!({ "id": "nope" })), Err(Error::NotFound(_))));
    }

    #[test]
    fn those_of_messages_not_sent_yet_outlive_the_memory_until_they_go() {
        let dir = std::env::temp_dir().join(format!("loom-drafts-{}", crate::rt::uuid()));
        let (a, b) = (put(Blob::from(&b"one"[..])), put(Blob::from(&b"two"[..])));
        keep(&dir, &[&a, &b, "../outside", "gone"]);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        // loomd started again: the memory empty.
        BLOBS.take();
        assert_eq!(get(&a), None);
        kept_in(dir.clone());
        assert_eq!(get(&a).as_deref(), Some(&b"one"[..]));
        assert_eq!(get(&format!("../{}/{a}", dir.file_name().unwrap().to_str().unwrap())), None, "an id is no path");
        // One sent, or taken out.
        keep(&dir, &[&b]);
        assert_eq!((get(&a), get(&b).as_deref()), (None, Some(&b"two"[..])));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
