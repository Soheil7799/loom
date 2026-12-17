//! Speech to text: on this computer (asr.rs, a model the user downloads in the settings), or
//! through an endpoint the user sets: the OpenAI-style `/audio/transcriptions` that Groq,
//! OpenAI and local Whisper servers (speaches, LocalAI, whisper.cpp's server) answer. Used by
//! the composer's microphone and for Telegram voice messages.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::settings;

/// Switched on, with a model downloaded or somewhere to send the audio.
pub fn configured() -> bool {
    let s = settings::get();
    s.stt_enabled && if s.stt_local.is_empty() { !s.stt_url.trim().is_empty() } else { crate::asr::ready(&s.stt_local) }
}

/// The vocabulary hint, at most this many characters (Whisper reads 224 tokens of it).
const HINT_MOST: usize = 600;

/// `audio` (a file named `name`, of type `mime`) as text, to `done` on the main loop. Said to
/// `agent`: its project's words go along as a hint (`vocabulary`).
pub fn transcribe(audio: Vec<u8>, name: &str, mime: &str, agent: Option<&crate::agent::Agent>, done: impl FnOnce(Result<String, String>) + 'static) {
    let s = settings::get();
    let size = audio.len();
    if !s.stt_local.is_empty() {
        let (model, language) = (s.stt_local.clone(), s.stt_language.trim().to_owned());
        crate::rt::spawn_local(async move {
            let result = crate::rt::spawn_blocking(move || crate::asr::transcribe(&model, &language, &audio)).await.unwrap_or_else(|_| Err("the transcription stopped".to_owned()));
            crate::log::debug!("stt", "local, {size} bytes → {:?}", result.as_ref().map(|t| t.chars().count()));
            done(result);
        });
        return;
    }
    let (url, key, model, language) = (s.stt_url.trim().to_owned(), s.stt_key.trim().to_owned(), s.stt_model.trim().to_owned(), s.stt_language.trim().to_owned());
    let (name, mime) = (name.to_owned(), mime.to_owned());
    // (the files it changed last: the end of its list)
    let about = agent.map(|a| (a.project.clone(), a.cwd.clone(), a.files().into_iter().rev().take(5).map(|(f, _)| f).collect::<Vec<_>>()));
    crate::rt::spawn_local(async move {
        let result = crate::rt::spawn_blocking(move || {
            let hint = about.map(|(project, folder, files)| vocabulary(&project, &folder, &files)).unwrap_or_default();
            request(&url, &key, &model, &language, &hint, &audio, &name, &mime)
        })
            .await
            .unwrap_or_else(|_| Err("the request stopped".to_owned()));
        crate::log::debug!("stt", "{size} bytes → {:?}", result.as_ref().map(|t| t.chars().count()));
        done(result);
    });
}

/// The endpoint: the address as given if it names the transcriptions path, else that path
/// under it ("https://api.groq.com/openai/v1" → …/v1/audio/transcriptions).
fn endpoint(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    if url.ends_with("/transcriptions") { url.to_owned() } else { format!("{url}/audio/transcriptions") }
}

/// Words a recording about this work may hold, for the service's `prompt` (Whisper spells
/// them as given instead of guessing): the project's name, the names at the top of `folder`,
/// and names from `files` (identifiers written in snake_case or camelCase). Comma-separated, at
/// most HINT_MOST characters.
fn vocabulary(project: &Path, folder: &Path, files: &[PathBuf]) -> String {
    let mut words: Vec<String> = project.file_name().map(|n| n.to_string_lossy().into_owned()).into_iter().collect();
    let mut top: Vec<String> = std::fs::read_dir(folder).into_iter().flatten().flatten().filter_map(|e| {
        let path = e.path();
        let name = if path.is_dir() { path.file_name() } else { path.file_stem() }?.to_string_lossy().into_owned();
        (!name.starts_with('.')).then_some(name)
    }).collect();
    top.sort();
    words.extend(top);
    // Their names only, never what is in them: the hint goes to the speech service, and a
    // file's text can hold a key or a token (an .env, a config).
    words.extend(files.iter().filter(|f| !f.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))).filter_map(|f| Some(f.file_stem()?.to_string_lossy().into_owned())));
    let mut hint = String::new();
    let mut seen = std::collections::HashSet::new();
    for word in words.into_iter().filter(|w| !w.is_empty()) {
        if hint.len() + word.len() + 2 > HINT_MOST {
            break;
        }
        if seen.insert(word.clone()) {
            if !hint.is_empty() {
                hint.push_str(", ");
            }
            hint.push_str(&word);
        }
    }
    hint
}

#[allow(clippy::too_many_arguments)]
fn request(url: &str, key: &str, model: &str, language: &str, hint: &str, audio: &[u8], name: &str, mime: &str) -> Result<String, String> {
    if url.is_empty() {
        return Err("no speech-to-text address in the settings".to_owned());
    }
    let boundary = format!("loom-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    let mut body = Vec::with_capacity(audio.len() + 1024);
    let mut field = |name: &str, value: &str| {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    };
    // None given: none sent (a local Whisper server picks its own; Groq and OpenAI say they
    // need one).
    if !model.is_empty() {
        field("model", model);
    }
    field("response_format", "json");
    if !language.is_empty() {
        field("language", language);
    }
    if !hint.is_empty() {
        field("prompt", hint);
    }
    // A name with quotes or line breaks would break the form.
    let name: String = name.chars().map(|c| if c == '"' || c == '\\' || c.is_control() { '_' } else { c }).collect();
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n").as_bytes());
    body.extend_from_slice(audio);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let client: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(120))).http_status_as_error(false).build().into();
    let mut call = client.post(&endpoint(url)).header("content-type", &format!("multipart/form-data; boundary={boundary}"));
    if !key.is_empty() {
        call = call.header("authorization", &format!("Bearer {key}"));
    }
    let hide = |e: String| if key.is_empty() { e } else { e.replace(key, "…") };
    let mut response = call.send(&body[..]).map_err(|e| hide(format!("can't reach it: {e}")))?;
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().map_err(|e| hide(e.to_string()))?;
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status != 200 {
        let why = value["error"]["message"].as_str().or_else(|| value["error"].as_str()).or_else(|| value["detail"].as_str()).map(str::to_owned);
        return Err(format!("it answered {status}: {}", why.unwrap_or_else(|| text.chars().take(200).collect())));
    }
    value["text"].as_str().map(|t| t.trim().to_owned()).ok_or_else(|| "it answered without text".to_owned())
}

/// A second of silence as WAV (16 kHz mono): for the settings' Test.
pub fn silence() -> Vec<u8> {
    let samples = 16_000u32;
    let data = samples * 2;
    let mut wav = Vec::with_capacity(44 + data as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&16_000u32.to_le_bytes());
    wav.extend_from_slice(&32_000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data.to_le_bytes());
    wav.resize(44 + data as usize, 0);
    wav
}

/// The microphone, recording to a file until finished.
pub struct Recording {
    child: Child,
    path: PathBuf,
}

/// Recordings made so far (each to a file of its own).
static TAKES: AtomicU32 = AtomicU32::new(0);

/// Starts recording from the default microphone (PipeWire, else ALSA): 16 kHz mono WAV, to
/// a file of its own. The recorder dies with loom.
pub fn record() -> Result<Recording, String> {
    let dir = crate::state::dir().join("voice");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // What a loom that ended mid-recording left behind: another process's, over an hour old
    // (another loom recording now keeps its file).
    let me = format!("{}-", std::process::id());
    let hour = Duration::from_secs(3600);
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > hour);
        if !entry.file_name().to_string_lossy().starts_with(&me) && old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let path = dir.join(format!("{me}{}.wav", TAKES.fetch_add(1, Ordering::SeqCst)));
    let file = path.to_string_lossy().into_owned();
    let tries: [(&str, Vec<&str>); 2] = [
        ("pw-record", vec!["--rate", "16000", "--channels", "1", "--format", "s16", &file]),
        ("arecord", vec!["-q", "-f", "S16_LE", "-r", "16000", "-c", "1", &file]),
    ];
    for (program, args) in tries {
        if crate::paths::find_program(program).is_none() {
            continue;
        }
        let mut command = Command::new(program);
        command.args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        // SAFETY: prctl only, between fork and exec: loom gone, the recorder goes too.
        unsafe {
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                Ok(())
            });
        }
        let child = command.spawn();
        if let Ok(child) = child {
            return Ok(Recording { child, path });
        }
    }
    Err("no recorder found (pw-record or arecord)".to_owned())
}

impl Recording {
    /// Stops it and gives the WAV (the recorder writes its header when told to stop). Blocks
    /// up to 3 s: run off the main loop.
    pub fn finish(mut self) -> Result<Vec<u8>, String> {
        // SAFETY: plain kill(2) on our own child, not yet waited for (its pid is not reused).
        unsafe { libc::kill(self.child.id() as i32, libc::SIGINT) };
        let until = Instant::now() + Duration::from_secs(3);
        while matches!(self.child.try_wait(), Ok(None)) {
            if Instant::now() > until {
                // Stuck (a device gone): stopped hard; what was written may still read.
                let _ = self.child.kill();
                let _ = self.child.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let audio = std::fs::read(&self.path).map_err(|e| format!("the recording could not be read: {e}"))?;
        let _ = std::fs::remove_file(&self.path);
        if audio.len() <= 44 {
            return Err("nothing was recorded (is a microphone connected?)".to_owned());
        }
        Ok(audio)
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        // Dropped without finishing (the window closed): the recorder stops too.
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        // Not kept: what was said goes nowhere unless sent.
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_endpoint_is_found_under_a_base_address() {
        assert_eq!(super::endpoint("https://api.groq.com/openai/v1/"), "https://api.groq.com/openai/v1/audio/transcriptions");
        assert_eq!(super::endpoint("http://127.0.0.1:8000/v1/audio/transcriptions"), "http://127.0.0.1:8000/v1/audio/transcriptions");
    }

    #[test]
    fn the_hint_is_the_projects_words() {
        let root = std::env::temp_dir().join(format!("loom-stt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("tidepool");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::write(project.join("Cargo.toml"), "").unwrap();
        std::fs::write(project.join("src/lib.rs"), "let api_key = \"sk_live_secretToken\";\n").unwrap();
        std::fs::write(project.join(".env"), "TOKEN=ghp_secretValue\n").unwrap();
        let hint = super::vocabulary(&project, &project, &[project.join("src/lib.rs"), project.join(".env"), root.join("gone.rs")]);
        assert_eq!(hint, "tidepool, Cargo, src, lib, gone", "names only, never what the files hold");
        // capped, at a whole word
        for i in 0..300 {
            std::fs::write(project.join(format!("module_{i}.rs")), "").unwrap();
        }
        let hint = super::vocabulary(&project, &project, &[]);
        assert!(hint.len() <= super::HINT_MOST, "{hint}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_second_of_silence_is_a_wav() {
        let wav = super::silence();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(wav.len(), 44 + 32_000);
    }
}
