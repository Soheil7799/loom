//! Meaning search, optional (off by default): vectors from a local embedding model served by
//! Ollama, for loom_find (the code) and the note search. A question finds what it means, not
//! only what shares its words (on loom's, a Go/TSX and a Python repo, embeddinggemma found the
//! right definition first about twice as often as words did).
//!
//! Each piece's vector is kept on disk by model and by its text's hash, so it is embedded
//! once whichever agent's process asks; until all of a project's or vault's pieces have one,
//! a search uses words alone and says how far the indexing is. loomd starts what it needs
//! (`ollama serve` when nothing answers on this machine, the model pulled when missing) and
//! says how it is in the `embeddings` resource. Ollama runs only while it is used: a search
//! (in loomd or an agent's tools) wakes it, and the Ollama loomd started is stopped after
//! `IDLE_STOP` without one (an Ollama loom didn't start is never stopped).
//! Nothing is indexed ahead: a project's or vault's first search starts it (and answers by
//! words until it is done), so an agent that never searches never wakes the model.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};

/// Pieces sent to the model at once.
const BATCH: usize = 32;
/// Indexing waits this many times as long as the model took on each chunk before the next,
/// at most `MAX_IDLE` (under the model's keep_alive: a longer wait would reload it each chunk).
const IDLE_PER_BUSY: u32 = 3;
const MAX_IDLE: Duration = Duration::from_secs(45);
/// The Ollama loomd started is stopped after this long without a search.
const IDLE_STOP: Duration = Duration::from_secs(5 * 60);

/// How this process gets Ollama running before it asks it: loomd starts it itself, an agent's
/// tools ask loomd (`embed_wake`). None: nothing to wake (the call fails as it would).
type Waker = Box<dyn Fn(&Model) + Send + Sync>;
static WAKE: OnceLock<Waker> = OnceLock::new();
/// loomd: when meaning search was last used (seconds since loomd began).
static LAST_USE: AtomicU64 = AtomicU64::new(0);
/// loomd: requests or downloads under way; Ollama is never stopped under them.
static BUSY: AtomicUsize = AtomicUsize::new(0);
/// loomd: the Ollama it started, while it runs (not yet waited for: its pid is its own).
/// With the URL it serves.
static OLLAMA: Mutex<Option<(std::process::Child, String)>> = Mutex::new(None);
/// loomd: the idle stop is under way (a search seeing Ollama answer waits for it instead).
static STOPPING: AtomicBool = AtomicBool::new(false);
/// Whether this loomd has started Ollama since it began: a later start is a restart after an
/// idle stop (the first is `ensure`'s, at the start or when Settings change).
static EVER_STARTED: AtomicBool = AtomicBool::new(false);
/// One start or stop at a time (searches in several threads may find it down together).
static STARTING: Mutex<()> = Mutex::new(());
/// A start for another process's search is under way (one thread for all of them).
static WAKING: AtomicBool = AtomicBool::new(false);
/// This process is loomd (its waker starts Ollama itself).
static IN_LOOMD: AtomicBool = AtomicBool::new(false);

/// How this process wakes Ollama (the first call wins).
pub fn on_wake(wake: impl Fn(&Model) + Send + Sync + 'static) {
    let _ = WAKE.set(Box::new(wake));
}

/// Seconds since this process began (a clock that never jumps).
fn now() -> u64 {
    static BEGAN: OnceLock<std::time::Instant> = OnceLock::new();
    BEGAN.get_or_init(std::time::Instant::now).elapsed().as_secs()
}

fn used() {
    LAST_USE.store(now(), Ordering::SeqCst);
}

/// Whether Ollama answers at `model.url` within `tries` half seconds (0: asked once).
fn answers_within(model: &Model, tries: u32) -> bool {
    let (quick, version) = (client(3), format!("{}/api/version", model.url));
    for n in 0..=tries {
        if call(&quick, &version, None).is_ok() {
            return true;
        }
        if n < tries {
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    false
}

/// loomd: meaning search is in use; Ollama started at `model.url` if nothing answers there
/// (blocks up to 15 s: off the main thread).
pub fn wake_here(model: &Model) -> Result<(), String> {
    used();
    // (stamped before looking: a stop that starts later sees the use and keeps it)
    if !STOPPING.load(Ordering::SeqCst) && answers_within(model, 0) {
        return Ok(());
    }
    let _one = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    // Another thread may have started it while this one waited (a stop is over by now).
    if answers_within(model, 0) {
        return Ok(());
    }
    if !local(&model.url) {
        return Err(format!("nothing answers at {}", model.url));
    }
    let program = crate::paths::find_program("ollama").ok_or("Ollama isn't installed (on Arch: pacman -S ollama-cuda, or ollama without a GPU)")?;
    start_ollama(&program, &model.url)?;
    EVER_STARTED.store(true, Ordering::SeqCst);
    used();
    if answers_within(model, 30) { Ok(()) } else { Err("Ollama was started but doesn't answer yet; its log: ~/.local/state/loom/ollama.log".into()) }
}

/// loomd: meaning search used now; while `Busy` lives, Ollama isn't stopped.
struct Busy(());

impl Busy {
    fn new() -> Busy {
        BUSY.fetch_add(1, Ordering::SeqCst);
        used();
        Busy(())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        used();
        BUSY.fetch_sub(1, Ordering::SeqCst);
    }
}

/// loomd, for another process's search (`embed_wake`, on the main thread: never waits):
/// seen as use; true when the Ollama loomd ran is being started again (worth waiting for).
pub fn wake_soon(model: Model) -> bool {
    used();
    if WAKING.load(Ordering::SeqCst) {
        return true;
    }
    let running = match OLLAMA.try_lock() {
        Ok(slot) => slot.is_some(),
        // Being stopped right now: started again once it is gone.
        Err(_) => false,
    };
    if running || !EVER_STARTED.load(Ordering::SeqCst) || !local(&model.url) {
        return false;
    }
    if !WAKING.swap(true, Ordering::SeqCst) {
        std::thread::spawn(move || {
            let _ = wake_here(&model);
            WAKING.store(false, Ordering::SeqCst);
        });
    }
    true
}

/// Waits (up to 30 s: an idle stop's end, then a start) for Ollama to answer at `model.url`:
/// woken by another process.
pub fn wait_for(model: &Model) {
    answers_within(model, 60);
}

/// Unused for `idle_stop` with nothing under way: time to stop (`last_use` and `now` in
/// seconds).
fn idle(busy: usize, last_use: u64, now: u64, idle_stop: Duration) -> bool {
    busy == 0 && now.saturating_sub(last_use) >= idle_stop.as_secs()
}

/// loomd: the Ollama it started stopped once unused for `IDLE_STOP` (checked every 30 s),
/// unless a model is still loaded (a request from any process, or one under a minute ago).
fn stop_when_idle() {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(30));
            let quiet = || idle(BUSY.load(Ordering::SeqCst), LAST_USE.load(Ordering::SeqCst), now(), IDLE_STOP);
            if !quiet() {
                continue;
            }
            // No start while it stops, and a search that came meanwhile keeps it.
            let _one = STARTING.lock().unwrap_or_else(|e| e.into_inner());
            let mut slot = OLLAMA.lock().unwrap_or_else(|e| e.into_inner());
            let Some((child, url)) = slot.as_mut() else { continue };
            STOPPING.store(true, Ordering::SeqCst);
            let loaded = call(&client(3), &format!("{url}/api/ps"), None).map(|ps| ps["models"].as_array().is_some_and(|m| !m.is_empty()));
            if !quiet() || loaded.unwrap_or(false) {
                STOPPING.store(false, Ordering::SeqCst);
                continue;
            }
            if child.try_wait().is_ok_and(|done| done.is_none())
                && let Ok(pid) = libc::pid_t::try_from(child.id())
            {
                // SAFETY: a signal to loomd's own child, not yet waited for, so its pid is
                // still its own.
                unsafe { libc::kill(pid, libc::SIGTERM) };
                // Gone (the port free) before a new start may run: 10 s, then killed.
                let gone = (0..100).any(|_| {
                    std::thread::sleep(Duration::from_millis(100));
                    child.try_wait().is_ok_and(|done| done.is_some())
                });
                if !gone {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            *slot = None;
            STOPPING.store(false, Ordering::SeqCst);
        }
    });
}

/// Where the model is and which: what loomd's settings say (`embed_info` for an agent's tools).
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub url: String,
    pub name: String,
}

impl Model {
    pub fn from_settings(s: &crate::settings::Settings) -> Model {
        Model { url: s.embed_url.trim_end_matches('/').to_owned(), name: s.embed_model.clone() }
    }

    /// `text` as the model wants it said: each model was trained with its own wording for a
    /// question and for what is searched.
    fn worded(&self, text: &str, query: bool) -> String {
        if self.name.starts_with("embeddinggemma") {
            if query { format!("task: code retrieval | query: {text}") } else { format!("title: none | text: {text}") }
        } else if self.name.starts_with("nomic-embed") {
            format!("{}{text}", if query { "search_query: " } else { "search_document: " })
        } else if self.name.starts_with("qwen3-embedding") && query {
            format!("Instruct: Given a question, find the code or note that answers it\nQuery: {text}")
        } else {
            text.to_owned()
        }
    }

    /// Ollama made ready for a request by this process's waker; in loomd, kept up until the
    /// returned guard drops.
    fn wake(&self) -> Option<Busy> {
        let wake = WAKE.get()?;
        wake(self);
        IN_LOOMD.load(Ordering::SeqCst).then(Busy::new)
    }

    /// Unit vectors for `texts` (questions when `query`), in their order.
    pub fn embed(&self, texts: &[String], query: bool) -> Result<Vec<Vec<f32>>, String> {
        // Ollama running (started again after an idle stop), kept up until this is done.
        let _busy = self.wake();
        self.embed_awake(texts, query)
    }

    /// [`embed`](Self::embed) with Ollama already woken.
    fn embed_awake(&self, texts: &[String], query: bool) -> Result<Vec<Vec<f32>>, String> {
        let client = client(300);
        let mut out = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(BATCH) {
            let input: Vec<String> = chunk.iter().map(|t| self.worded(t, query)).collect();
            // The model leaves memory a minute after its last use (Ollama keeps it 5 by default:
            // ~600 MB held between searches that come minutes apart).
            let answer = call(&client, &format!("{}/api/embed", self.url), Some(json!({ "model": self.name, "input": input, "truncate": true, "keep_alive": "1m" })))?;
            let vectors = answer["embeddings"].as_array().ok_or_else(|| format!("{} answered without vectors", self.name))?;
            for v in vectors {
                let mut v: Vec<f32> = v.as_array().into_iter().flatten().filter_map(|x| x.as_f64()).map(|x| x as f32).collect();
                let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(f32::EPSILON);
                v.iter_mut().for_each(|x| *x /= norm);
                out.push(v);
            }
        }
        if out.len() != texts.len() {
            return Err(format!("{} gave {} vectors for {} pieces", self.name, out.len(), texts.len()));
        }
        Ok(out)
    }
}

fn client(seconds: u64) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(seconds))).http_status_as_error(false).build().into()
}

/// A GET (no body) or POST to Ollama, its JSON answer.
fn call(client: &ureq::Agent, url: &str, body: Option<Value>) -> Result<Value, String> {
    let sent = match body {
        Some(body) => client.post(url).header("content-type", "application/json").send(body.to_string()),
        None => client.get(url).call(),
    };
    let mut response = sent.map_err(|e| format!("can't reach {url}: {e}"))?;
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().map_err(|e| e.to_string())?;
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status >= 400 {
        return Err(value["error"].as_str().map(str::to_owned).unwrap_or_else(|| format!("{url} answered {status}")));
    }
    Ok(value)
}

/// A text's key in the vectors kept (FNV-1a: the same in every process and release).
pub fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

/// The vectors one model gave, kept in `~/.cache/loom/embeddings/<model>.vec`: records of
/// hash (u64), length (u32) and the floats, all little-endian, appended by any process (one
/// write each) and read by all. Only where each vector is (16 bytes a vector) is held in
/// memory: a vector is read from the file when a search needs it (the file runs to hundreds of
/// MB, and each agent's `loom mcp` and loomd would otherwise hold all of it).
pub struct Vectors {
    path: PathBuf,
    /// Each hash's vector: where its floats start in the file, and how many.
    at: HashMap<u64, (u64, u32)>,
    file: Option<std::fs::File>,
    /// How far the file is read (what other processes append after is read at the next look).
    read_to: u64,
}

impl Vectors {
    pub fn open(model: &str) -> Vectors {
        let file = model.replace(['/', ':'], "-");
        let dir = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).unwrap_or_else(|| crate::paths::home().join(".cache"));
        Vectors::at(dir.join("loom").join("embeddings").join(format!("{file}.vec")))
    }

    fn at(path: PathBuf) -> Vectors {
        let mut vectors = Vectors { path, at: HashMap::new(), file: None, read_to: 0 };
        vectors.reload();
        vectors
    }

    /// Where the vectors appended since the last look are (a record still being written
    /// waits): only their headers are read, the floats skipped.
    pub fn reload(&mut self) {
        if self.file.is_none() {
            self.file = std::fs::File::open(&self.path).ok();
        }
        let Some(file) = &self.file else { return };
        let Ok(length) = file.metadata().map(|m| m.len()) else { return };
        let mut reader = std::io::BufReader::with_capacity(1 << 16, file);
        if reader.seek(SeekFrom::Start(self.read_to)).is_err() {
            return;
        }
        let mut header = [0u8; 12];
        while length.saturating_sub(self.read_to) >= 12 && reader.read_exact(&mut header).is_ok() {
            let hash = u64::from_le_bytes(header[..8].try_into().unwrap_or_default());
            let n = u32::from_le_bytes(header[8..].try_into().unwrap_or_default());
            let floats = self.read_to + 12;
            if floats + u64::from(n) * 4 > length {
                break;
            }
            self.at.insert(hash, (floats, n));
            self.read_to = floats + u64::from(n) * 4;
            if reader.seek_relative(i64::from(n) * 4).is_err() {
                break;
            }
        }
    }

    pub fn has(&self, hash: u64) -> bool {
        self.at.contains_key(&hash)
    }

    /// The vector of `hash`, read from the file.
    pub fn get(&self, hash: u64) -> Option<Vec<f32>> {
        use std::os::unix::fs::FileExt;
        let (offset, n) = *self.at.get(&hash)?;
        let mut bytes = vec![0u8; n as usize * 4];
        self.file.as_ref()?.read_exact_at(&mut bytes, offset).ok()?;
        Some(bytes.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect())
    }

    /// New vectors kept, for every process.
    pub fn add(&mut self, items: Vec<(u64, Vec<f32>)>) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let mut bytes = Vec::new();
        for (hash, v) in &items {
            bytes.extend(hash.to_le_bytes());
            bytes.extend((v.len() as u32).to_le_bytes());
            v.iter().for_each(|x| bytes.extend(x.to_le_bytes()));
        }
        // shortcut: two processes appending at once rely on one O_APPEND write staying whole
        // (true for local files on Linux); a lost record is only embedded again.
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&self.path).map_err(|e| e.to_string())?;
        file.write_all(&bytes).map_err(|e| e.to_string())?;
        self.reload();
        Ok(())
    }
}

/// A turn at indexing: the lock file held until dropped.
struct Turn<'a>(&'a std::fs::File);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// One process's meaning search over one set of pieces (a project's code, a vault): vectors
/// for what lacks one are made in the background; a question is answered once all have one.
pub struct Meaning {
    model: Model,
    vectors: Arc<Mutex<Vectors>>,
    busy: Arc<AtomicBool>,
    failed: Arc<Mutex<Option<String>>>,
    /// Set when this search is dropped (another model chosen): its indexing stops.
    gone: Arc<AtomicBool>,
}

impl Drop for Meaning {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::SeqCst);
    }
}

impl Meaning {
    pub fn new(model: Model) -> Meaning {
        let vectors = Arc::new(Mutex::new(Vectors::open(&model.name)));
        Meaning { model, vectors, busy: Arc::default(), failed: Arc::default(), gone: Arc::default() }
    }

    pub fn model(&self) -> &Model {
        &self.model
    }

    /// Each piece's likeness to `query` (cosine, -1 to 1), in the pieces' order; Err says why
    /// not yet (indexing, so many done) or not at all. Starts the indexing when pieces lack
    /// a vector.
    pub fn scores(&self, pieces: &[(u64, String)], query: &str) -> Result<Vec<f32>, String> {
        let missing: Vec<(u64, String)> = {
            let mut vectors = self.vectors.lock().unwrap_or_else(|e| e.into_inner());
            vectors.reload();
            pieces.iter().filter(|(h, _)| !vectors.has(*h)).cloned().collect()
        };
        if !missing.is_empty() {
            if let Some(why) = self.failed.lock().unwrap_or_else(|e| e.into_inner()).take() {
                return Err(format!("meaning search failed ({why}); words alone this time, it tries again at the next search"));
            }
            let total = missing.len();
            if !self.busy.swap(true, Ordering::SeqCst) {
                let (model, vectors, busy, failed, gone) = (self.model.clone(), self.vectors.clone(), self.busy.clone(), self.failed.clone(), self.gone.clone());
                std::thread::spawn(move || {
                    // One process embeds a chunk at a time, rest included (several agents would
                    // embed the same pieces side by side): the others wait their turn, then skip
                    // what it made.
                    let path = vectors.lock().unwrap_or_else(|e| e.into_inner()).path.with_extension("lock");
                    let _ = path.parent().map(std::fs::create_dir_all);
                    let turn = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path).ok();
                    let chunks = missing.chunks(BATCH * 4);
                    let last = chunks.len().saturating_sub(1);
                    for (i, chunk) in chunks.enumerate() {
                        if gone.load(Ordering::SeqCst) {
                            break;
                        }
                        // (unlocked when this turn's guard drops; no lock file: no turns)
                        let _turn = turn.as_ref().filter(|f| f.lock().is_ok()).map(Turn);
                        // Another agent's process may have embedded these meanwhile (each indexes
                        // what it finds missing): only what is still missing.
                        let chunk: Vec<&(u64, String)> = {
                            let mut vectors = vectors.lock().unwrap_or_else(|e| e.into_inner());
                            vectors.reload();
                            chunk.iter().filter(|(h, _)| !vectors.has(*h)).collect()
                        };
                        if chunk.is_empty() {
                            continue;
                        }
                        let texts: Vec<String> = chunk.iter().map(|(_, t)| t.clone()).collect();
                        // (a cold start's wait isn't the model's work)
                        let _busy = model.wake();
                        let started = std::time::Instant::now();
                        let made = model.embed_awake(&texts, false);
                        let took = started.elapsed();
                        let made = made.and_then(|vs| vectors.lock().unwrap_or_else(|e| e.into_inner()).add(chunk.iter().map(|(h, _)| *h).zip(vs).collect()));
                        if let Err(why) = made {
                            *failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(why);
                            break;
                        }
                        // Busy a quarter of the time: indexing a big project takes four times
                        // as long but keeps a laptop's fans quiet (at full speed it ran its CPU and
                        // GPU for minutes).
                        if i < last {
                            // In steps: a dropped search stops resting (and gives up its turn) soon.
                            let rest = (took * IDLE_PER_BUSY).min(MAX_IDLE);
                            let until = std::time::Instant::now() + rest;
                            while std::time::Instant::now() < until && !gone.load(Ordering::SeqCst) {
                                std::thread::sleep(Duration::from_millis(500).min(until.saturating_duration_since(std::time::Instant::now())));
                            }
                        }
                    }
                    busy.store(false, Ordering::SeqCst);
                });
            }
            return Err(format!("meaning search is indexing: {total} pieces left to embed (once); words alone until then"));
        }
        let q = self.model.embed(&[query.to_owned()], true)?.remove(0);
        let vectors = self.vectors.lock().unwrap_or_else(|e| e.into_inner());
        Ok(pieces.iter().map(|(h, _)| vectors.get(*h).map_or(-1.0, |v| v.iter().zip(&q).map(|(a, b)| a * b).sum())).collect())
    }
}

/// Scores by meaning for `pieces`, from the search `held` (made anew for another model): Err
/// says why words alone answer this time.
pub fn scores_in(held: &Mutex<Option<Meaning>>, model: Model, pieces: &[(u64, String)], query: &str) -> Result<Vec<f32>, String> {
    let mut held = held.lock().unwrap_or_else(|e| e.into_inner());
    if held.as_ref().is_none_or(|m| *m.model() != model) {
        *held = Some(Meaning::new(model));
    }
    held.as_ref().ok_or("no meaning search")?.scores(pieces, query)
}

/// The model for the notes when meaning search for them is on and ready (loomd's last check),
/// for Scribe, which works off the thread the settings are on.
static NOTES_READY: Mutex<Option<Model>> = Mutex::new(None);

pub fn notes_model() -> Option<Model> {
    NOTES_READY.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn notes_ready(model: Option<Model>) {
    *NOTES_READY.lock().unwrap_or_else(|e| e.into_inner()) = model;
}

/// The order `scores` put the pieces in, best first.
pub fn order(scores: &[f32]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..scores.len()).collect();
    order.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]));
    order
}

/// How meaning search stands, for the `embeddings` resource: `state` (off, checking,
/// starting, pulling, ready, failed) and a sentence for people.
pub fn status(state: &str, detail: &str) -> Value {
    json!({ "id": "status", "state": state, "detail": detail })
}

/// Is `url` on this machine (where loom may start Ollama itself)?
fn local(url: &str) -> bool {
    let host = url.split("://").nth(1).unwrap_or(url).split(['/', ':']).next().unwrap_or("");
    matches!(host, "127.0.0.1" | "localhost" | "[" | "::1")
}

/// Gets meaning search ready (off the main thread: it waits on the network): Ollama started
/// when nothing answers on this machine, the model checked. Ok("pull"): it lacks the model.
pub fn ensure(model: &Model) -> Result<&'static str, String> {
    wake_here(model)?;
    let quick = client(3);
    let tags = call(&quick, &format!("{}/api/tags", model.url), None)?;
    let has = tags["models"].as_array().into_iter().flatten().filter_map(|m| m["name"].as_str()).any(|n| n == model.name || n.strip_suffix(":latest") == Some(&model.name));
    if !has {
        return Ok("pull");
    }
    model.embed(&["loom".to_owned()], true).map(|_| "ready")
}

/// The model downloaded (minutes: hundreds of MB).
pub fn pull(model: &Model) -> Result<(), String> {
    call(&client(3600), &format!("{}/api/pull", model.url), Some(json!({ "model": model.name, "stream": false })))
        .map(|_| ())
        .map_err(|why| format!("couldn't download {} (is that a model's name in Ollama's library?): {why}", model.name))
}

/// `ollama serve` in the background, answering where `url` says, its output in loom's state
/// folder. It ends with loomd (quit, killed or crashed): an Ollama loomd didn't start is never
/// touched.
fn start_ollama(program: &std::path::Path, url: &str) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let dir = crate::paths::home().join(".local/state/loom");
    let _ = std::fs::create_dir_all(&dir);
    let log = std::fs::File::create(dir.join("ollama.log")).map_err(|e| e.to_string())?;
    let mut command = std::process::Command::new(program);
    command
        .arg("serve")
        .env("OLLAMA_HOST", url.split("://").nth(1).unwrap_or(url).trim_end_matches('/'))
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    let loomd = libc::pid_t::try_from(std::process::id()).unwrap_or(0);
    // SAFETY: prctl and getppid only, between fork and exec.
    unsafe {
        command.pre_exec(move || {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            // loomd ended before the death signal was set: it would never come.
            if libc::getppid() != loomd {
                libc::_exit(0);
            }
            Ok(())
        });
    }
    // The death signal comes when the *thread* that started it ends: started from a thread
    // that lives as long as Ollama (waiting on it), not from a pool thread that may end first.
    let (sent, started) = std::sync::mpsc::channel();
    let url = url.trim_end_matches('/').to_owned();
    std::thread::spawn(move || match command.spawn() {
        Ok(child) => {
            let pid = child.id();
            *OLLAMA.lock().unwrap_or_else(|e| e.into_inner()) = Some((child, url));
            let _ = sent.send(Ok(()));
            // Alive as long as this Ollama (its death signal is this thread's): it ends when
            // Ollama exits on its own (cleared here) or the idle stop has taken it.
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let mut slot = OLLAMA.lock().unwrap_or_else(|e| e.into_inner());
                match slot.as_mut() {
                    Some((child, _)) if child.id() == pid => {
                        if child.try_wait().is_ok_and(|done| done.is_some()) {
                            *slot = None;
                            break;
                        }
                    }
                    _ => break,
                }
            }
        }
        Err(e) => {
            let _ = sent.send(Err(format!("can't start Ollama: {e}")));
        }
    });
    started.recv().map_err(|e| e.to_string())?
}

/// loomd's part: the `embeddings` resource, `embeddings_check` (Settings' Refresh), and a
/// check at the start and whenever meaning search's settings change.
pub fn serve() {
    use crate::api::{Error, Principal};
    let hub = crate::api::hub();
    hub.store("embeddings").set(vec![status("off", "Off: searches go by words.")]);
    // loomd's own searches (code search, Scribe) start Ollama themselves.
    IN_LOOMD.store(true, Ordering::SeqCst);
    on_wake(|model| {
        let _ = wake_here(model);
    });
    stop_when_idle();
    hub.handle_later("embeddings_check", |who, _, reply| {
        if !matches!(who, Principal::Window | Principal::Cli) {
            return reply(Err(Error::Forbidden("meaning search, but from loom's window or the CLI".into())));
        }
        check(Some(reply));
    });
    let key = |s: &crate::settings::Settings| (s.embed_code || s.embed_notes, Model::from_settings(s));
    let last = std::cell::RefCell::new(key(&crate::settings::get()));
    crate::settings::on_change(move |s| {
        if *last.borrow() != key(s) {
            *last.borrow_mut() = key(s);
            check(None);
        }
    });
    check(None);
}

fn publish(state: &str, detail: &str) -> Value {
    let item = status(state, detail);
    crate::api::hub().store("embeddings").upsert(item.clone());
    item
}

/// Meaning search made ready (Ollama started, the model pulled) and said, then `reply`.
fn check(reply: Option<crate::api::Reply>) {
    let s = crate::settings::get();
    let model = Model::from_settings(&s);
    notes_ready(None);
    if !(s.embed_code || s.embed_notes) {
        let item = publish("off", "Off: searches go by words.");
        if let Some(reply) = reply {
            reply(Ok(item));
        }
        return;
    }
    publish("checking", &format!("Looking for {} at {}…", model.name, model.url));
    crate::rt::spawn_local(async move {
        let asked = model.clone();
        let mut done = crate::rt::spawn_blocking(move || {
            let _busy = Busy::new();
            ensure(&asked)
        }).await.unwrap_or_else(|_| Err("the check stopped".into()));
        if done == Ok("pull") {
            publish("pulling", &format!("Downloading {} (once: a few hundred MB)…", model.name));
            let asked = model.clone();
            done = crate::rt::spawn_blocking(move || {
                let _busy = Busy::new();
                pull(&asked).and_then(|_| ensure(&asked))
            }).await.unwrap_or_else(|_| Err("the download stopped".into()));
        }
        let item = match done {
            Ok("ready") => {
                if crate::settings::get().embed_notes {
                    notes_ready(Some(model.clone()));
                }
                publish("ready", &format!("{} answers at {}: searches go by meaning (Ollama runs only while searching).", model.name, model.url))
            }
            Ok(_) => publish("failed", &format!("Ollama has no model named {}, even after the download.", model.name)),
            Err(why) => publish("failed", &why),
        };
        if let Some(reply) = reply {
            reply(Ok(item));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vectors_kept_by_one_process_are_read_by_another() {
        let path = std::env::temp_dir().join(format!("loom-vectors-{}.vec", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut one = Vectors::at(path.clone());
        let mut other = Vectors::at(path.clone());
        one.add(vec![(hash("fn a"), vec![0.6, 0.8]), (hash("fn b"), vec![1.0, 0.0])]).unwrap();
        assert_eq!(one.get(hash("fn a")), Some(vec![0.6, 0.8]));
        assert_eq!(other.get(hash("fn b")), None);
        other.reload();
        assert_eq!(other.get(hash("fn b")), Some(vec![1.0, 0.0]));
        // a record half written (another process mid-write) waits for the rest
        let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(&hash("fn c").to_le_bytes()).unwrap();
        other.reload();
        assert_eq!(other.get(hash("fn c")), None);
        file.write_all(&1u32.to_le_bytes()).unwrap();
        file.write_all(&0.5f32.to_le_bytes()).unwrap();
        other.reload();
        assert_eq!(other.get(hash("fn c")), Some(vec![0.5]));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn ollama_stops_only_when_nothing_is_under_way_for_the_whole_wait() {
        let wait = Duration::from_secs(300);
        assert!(idle(0, 100, 400, wait));
        assert!(!idle(0, 100, 399, wait), "used under 5 minutes ago");
        assert!(!idle(1, 0, 10_000, wait), "a request or download under way");
    }

    #[test]
    fn each_model_is_asked_in_its_own_words_and_loom_starts_ollama_only_here() {
        let m = |name: &str| Model { url: String::new(), name: name.into() };
        assert_eq!(m("embeddinggemma").worded("x", true), "task: code retrieval | query: x");
        assert_eq!(m("embeddinggemma:latest").worded("x", false), "title: none | text: x");
        assert_eq!(m("nomic-embed-text").worded("x", true), "search_query: x");
        assert_eq!(m("other").worded("x", true), "x");
        assert!(local("http://127.0.0.1:11434") && local("http://localhost:11434/") && !local("http://192.168.1.5:11434"));
        assert_ne!(hash("a"), hash("b"));
    }
}
