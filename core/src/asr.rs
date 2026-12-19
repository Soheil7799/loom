//! Speech to text on this computer: tinyasr (GPL-3.0-or-later, as loom), its models fetched
//! once from Hugging Face at a fixed revision, each checked against the SHA-256 written here,
//! into ~/.local/share/loom/asr. Live dictation (words as they are said) for the message box,
//! and whole recordings (Telegram's voice messages, the settings' test). Nothing is sent
//! anywhere: the audio stays on this machine.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use sha2::{Digest, Sha256};

/// The model repository's revision the hashes below are of.
const REVISION: &str = "444b8ff30da9237f4b0e9532bf483d158dde40cb";

/// The recognizers: (name, the languages it hears as codes joined by '-'; the size and
/// SHA-256 of its .tzf.gz).
pub const MODELS: &[(&str, u64, &str)] = &[
    ("am", 36730123, "51a75b6df8bdc1b1d220015c5a9849499dfe63b8e1c59b7e9d4fa5777f6bb827"),
    ("ar", 31288180, "ab77dcb6a17fd2b4b0d0ecf1534f6b1147ab28dbabcd6e5a4c4340bdd5eeb4e3"),
    ("be", 36771925, "550c75a2e67f7d9a8f9a294a30d174ea3d4e6823035ce7905581f034c406f744"),
    ("bg-sr-hr-bs-sl-mk", 36792910, "5a0818f88129b4ca15a6e5684901329a056661d9b8b8025d69ac8bb242d9d189"),
    ("bn", 35834382, "acf676cdf33b97072f83224a5af7af105f1a4d86d7e448b6a4afc5d387cba791"),
    ("el", 35845004, "d3f8672c1908d2bcc34c92ee33b32ea89deea0c0e94559b923d5b4a7f3cc2361"),
    ("en-es-it-pt", 32201841, "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20"),
    ("en-fa", 30111631, "026ec5da9f9eede7619f2c18e1fe2766a389dd6368f998572d2edc7cb9e36411"),
    ("en-km", 30127841, "3c967ecf85208ef859f8610084df306b844f01a82f072aeda1413f960774d590"),
    ("en-ru-uk", 33400935, "5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53"),
    ("fa", 35815690, "88dce8f9af55e337f325834222808017fe5764a35e5a8ac52375b4779808e71f"),
    ("fr-de", 32274593, "bad824503ae2250abab9004e36e863746e540209e01200a2294314e185a6b226"),
    ("gu-bn-pa-si-or-as", 38290793, "5199fb8981ed019731d7baa1b078043607814b9c10ee76f0ef741a4583d9c83d"),
    ("he", 37799563, "dcda824d137c690816796803af6dfccaab82beb3a1d9387e446803b12aa2d365"),
    ("hi-mr-ur", 31845582, "e3e961db0dfb0fc7508b70015280a1e7aae97d5a458840ca08b7d475e59a94ed"),
    ("hu-fi-et", 37774766, "1a9748a89206e1dd0d34111d36e9c26e6ce81118da9258287601adcaaebca353"),
    ("id-ms", 31307736, "5f4dc3a9a59b4ffbac3dfcef3cbd487c1859cb3967f38c1400e7a85230ae7eac"),
    ("ja", 38764152, "a45ae9ceefd835f445129186d305162ee40a2c7603b2c8bd762e4a51cbb303d7"),
    ("ka-hy", 36813389, "28977ea8f4dae34968e1bc8f717dc8c34773fdbad97e5991c4fa369e22e5d73b"),
    ("kk-ky", 37766858, "9af0bc3bb49824d7c5e02a9f81118b19d5d8984af75479a8ab18e8e0ccc7bd12"),
    ("ko", 37771646, "90628502ceb88b0d06f7d47a0d01f2a2c5be7ff5df940050c8a58837396a24f0"),
    ("ku", 36787158, "142e1985f19571e75761fecd7d40d27d67f6c21090e4245cdebbb28205b08ae8"),
    ("lt-lv", 36807639, "908d833e27a77289c20ff114b9567e45836d33eb7b79af037df649906b7d6991"),
    ("mn", 36715471, "4ad0c074a4996f2e7de27a96504b5967fb53dc218b1c701c7c7b34d87f50f295"),
    ("my", 35838550, "d0deec7b8c745e5f66424c3b98e745d300b0c5f881372a040216dfcbdffda7ce"),
    ("nl-sv-no-da-is-af", 38278216, "f3953e13b986071c11fc333ae6d9ca973fc0a67e9364fb5203e4ac7082e8d234"),
    ("pl-cs-sk", 31813763, "66ecf9a7b787e9dc77e8b1eb56357e38f309101ea8c531825b34961f8da891fd"),
    ("ro-sq", 36809390, "3ded1e7a2330cf38ebabbf1521d90f91ab6f3c32fbf01be009910fc190546d91"),
    ("ta-te-kn-ml", 38749394, "650a602c38c3472f0edc7aed79419fa059dc1b8887dc2e49e2333503add04853"),
    ("tg", 36742394, "362f72d70df36b7c7dfeb78b440165d2c3035468dcb39eed0997aa371ebe2f69"),
    ("th-lo", 36804870, "0293cfe94a3a344c308365e348570427d6436f7bcc737da961d69eedc4c2b7d8"),
    ("tk", 36778359, "17c8a03f92f6a80f3d20536fea81b685b8fe801f7b2226c767cf0f27fb27c967"),
    ("tr-az", 31313496, "8c24de3262e4615cb0734a32be7ebf9e48eaddf60d9a9bfd4f95d16bb0691a78"),
    ("tt-ba", 37754681, "3417ec872ce7cd9fff0935534a01d788d05b66d5c3e1b6c84f2b46d020442052"),
    ("uz", 34192838, "28593eb4d94907077162a508c3953913e25ee1ae7e1c49888812e86e4a955546"),
    ("vi", 36794068, "57435cb0ccc03aabd571b15fe550dcb5474f7abc75d4e7f541aaa7d5cf6d25fe"),
    ("yue", 39728127, "8e7cce5aed5c546930259bb7f0eb5073b72194c2a403775b5b30e00c32fec29e"),
    ("zh", 37248428, "533cd1ccf30fc6f4e0308dfa81f80f0323bacc51a927c1850a24e7a8e176bb59"),
];

/// Silero VAD, which every recognizer needs: (name, size and SHA-256 of its .gz).
const VAD: (&str, u64, &str) = ("silero_vad.onnx", 1936861, "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13");

/// Where the models are kept.
pub fn dir() -> PathBuf {
    crate::paths::data_dir().join("loom").join("asr")
}

fn tzf(name: &str) -> PathBuf {
    dir().join(format!("{name}.tzf"))
}

/// Whether each model asked about is on disk, as last found and when (the window asks each
/// frame). "Not there" is looked at again after a while: another process (the window, for
/// loomd) may have downloaded it.
static READY: std::sync::Mutex<Vec<(String, bool, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());

/// The model `name` and the VAD are on disk.
pub fn ready(name: &str) -> bool {
    if !MODELS.iter().any(|m| m.0 == name) {
        return false;
    }
    let mut known = READY.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&(_, here, at)) = known.iter().find(|k| k.0 == name)
        && (here || at.elapsed().as_secs() < 5)
    {
        return here;
    }
    let here = tzf(name).is_file() && dir().join(VAD.0).is_file();
    known.retain(|k| k.0 != name);
    known.push((name.to_owned(), here, std::time::Instant::now()));
    here
}

fn found(name: &str, here: bool) {
    let mut known = READY.lock().unwrap_or_else(|e| e.into_inner());
    known.retain(|k| k.0 != name);
    known.push((name.to_owned(), here, std::time::Instant::now()));
}

/// Fetches model `name` (and the VAD, if not here yet): checked, unzipped, then put in place
/// (a fetch cut short leaves nothing in its place). `progress(done, of)` in bytes. Blocks: run it
/// off the main loop.
pub fn download(name: &str, progress: impl Fn(u64, u64)) -> Result<(), String> {
    let &(_, size, sha) = MODELS.iter().find(|m| m.0 == name).ok_or_else(|| format!("no model named {name}"))?;
    std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    if !dir().join(VAD.0).is_file() {
        fetch(&format!("{}.gz", VAD.0), VAD.1, VAD.2, &dir().join(VAD.0), &|_, _| {})?;
    }
    if !tzf(name).is_file() {
        fetch(&format!("{name}.tzf.gz"), size, sha, &tzf(name), &progress)?;
    }
    found(name, true);
    Ok(())
}

/// `file` from the repository's models/, its hash checked, then unzipped to `to`: only a
/// whole, unchanged file is put in place (anything else leaves nothing).
fn fetch(file: &str, size: u64, sha: &str, to: &std::path::Path, progress: &dyn Fn(u64, u64)) -> Result<(), String> {
    let part = to.with_extension("part");
    let zipped = to.with_extension("part.gz");
    let result = fetch_into(file, size, sha, &zipped, &part, progress).and_then(|()| std::fs::rename(&part, to).map_err(|e| e.to_string()));
    let _ = std::fs::remove_file(&zipped);
    if let Err(why) = &result {
        let _ = std::fs::remove_file(&part);
        crate::log::debug!("asr", "{file}: {why}");
    }
    result
}

fn fetch_into(file: &str, size: u64, sha: &str, zipped: &std::path::Path, part: &std::path::Path, progress: &dyn Fn(u64, u64)) -> Result<(), String> {
    use std::time::Duration;
    let url = format!("https://huggingface.co/TelegramMessenger/TinyASR/resolve/{REVISION}/models/{file}");
    // (the body's limit: 30 minutes is ~20 KB/s; a stalled one fails, and Download shows again)
    let client: ureq::Agent = ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(20))).timeout_recv_body(Some(Duration::from_secs(1800))).build().into();
    let mut response = client.get(&url).call().map_err(|e| format!("can't fetch {file}: {e}"))?;
    let body = response.body_mut().with_config().limit(size + 1).reader();
    let mut hashed = Hashed { inner: body, hash: Sha256::new(), got: 0, size, progress };
    let mut kept = std::fs::File::create(zipped).map_err(|e| e.to_string())?;
    std::io::copy(&mut hashed, &mut kept).map_err(|e| format!("{file} stopped coming: {e}"))?;
    let got = data_encoding::HEXLOWER.encode(&hashed.hash.finalize());
    if hashed.got != size || got != sha {
        return Err(format!("{file} came changed or cut short (SHA-256 {got}): not kept"));
    }
    // Unzipped only once checked: a swapped file never inflates on disk.
    drop(kept);
    let zipped = std::fs::File::open(zipped).map_err(|e| e.to_string())?;
    let mut out = std::fs::File::create(part).map_err(|e| e.to_string())?;
    std::io::copy(&mut flate2::read::GzDecoder::new(std::io::BufReader::new(zipped)), &mut out).map_err(|e| format!("{file} doesn't unzip: {e}"))?;
    // On disk before it is named as ready: a power cut must not leave a short model.
    out.sync_all().map_err(|e| e.to_string())
}

/// A download read through its hash, saying how far it got.
struct Hashed<'a, R> {
    inner: R,
    hash: Sha256,
    got: u64,
    size: u64,
    progress: &'a dyn Fn(u64, u64),
}

impl<R: Read> Read for Hashed<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.hash.update(&buf[..n]);
        self.got += n as u64;
        (self.progress)(self.got, self.size);
        Ok(n)
    }
}

/// Model `name` loaded (~0.25 s), on a few of the machine's threads.
fn load(name: &str) -> Result<tinyasr::Models, String> {
    if !ready(name) {
        return Err(format!("the {name} model isn't downloaded (Settings → Speech to text)"));
    }
    let read = |p: PathBuf| std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()));
    let (asr, vad) = (read(tzf(name))?, read(dir().join(VAD.0))?);
    let mut models = tinyasr::Models::load(tinyasr::Files { asr: &asr, vad: &vad }).map_err(|e| {
        // (a file gone bad: Download shows again)
        let _ = std::fs::remove_file(tzf(name));
        found(name, false);
        format!("the {name} model doesn't load ({e}): download it again")
    })?;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, 4);
    models.set_threads(threads);
    Ok(models)
}

/// The languages to hear in: `language` if the model has it, else all of its own (the
/// recognizer picks one, each sentence).
fn langs(models: &tinyasr::Models, language: &str) -> Vec<String> {
    let language = language.trim();
    models.langs().into_iter().filter(|l| !language.is_empty() && l.eq_ignore_ascii_case(language)).map(str::to_owned).collect()
}

/// Words as written: a space between them, except before one that joins.
fn text<'a>(words: impl IntoIterator<Item = &'a tinyasr::Word>) -> String {
    let mut out = String::new();
    for w in words {
        if !out.is_empty() && !w.join {
            out.push(' ');
        }
        out.push_str(&w.text);
    }
    out
}

/// A whole recording as text, in model `name`. Audio loom reads itself: 16 kHz mono 16-bit WAV
/// (its own recordings); anything else (Telegram's Opus) through ffmpeg. Blocks.
pub fn transcribe(name: &str, language: &str, audio: &[u8]) -> Result<String, String> {
    let samples = match wav16k(audio) {
        Some(samples) => samples,
        None => decode(audio)?,
    };
    let models = load(name)?;
    let langs = langs(&models, language);
    let langs: Vec<&str> = langs.iter().map(String::as_str).collect();
    let words: Vec<tinyasr::Word> = tinyasr::Transcription::new(&models, &samples, &langs, tinyasr::DEFAULT_BEAM).flatten().collect();
    Ok(text(&words))
}

/// The samples of a 16 kHz mono 16-bit PCM WAV; None for any other audio.
fn wav16k(audio: &[u8]) -> Option<Vec<f32>> {
    if audio.get(..4)? != b"RIFF" || audio.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut at, mut format_ok) = (12, false);
    while at + 8 <= audio.len() {
        let (id, len) = (&audio[at..at + 4], u32::from_le_bytes(audio[at + 4..at + 8].try_into().ok()?) as usize);
        let body = at + 8;
        if id == b"fmt " {
            let f = audio.get(body..body + 16)?;
            let (kind, channels, rate, bits) = (u16::from_le_bytes([f[0], f[1]]), u16::from_le_bytes([f[2], f[3]]), u32::from_le_bytes([f[4], f[5], f[6], f[7]]), u16::from_le_bytes([f[14], f[15]]));
            format_ok = (kind, channels, rate, bits) == (1, 1, tinyasr::SAMPLE_RATE, 16);
        } else if id == b"data" {
            // A recorder stopped hard leaves its length unwritten: the rest of the file.
            let data = audio.get(body..(body.saturating_add(len)).min(audio.len()))?;
            return format_ok.then(|| data.as_chunks::<2>().0.iter().map(|s| f32::from(i16::from_le_bytes(*s)) / 32768.0).collect());
        }
        at = body + len + (len & 1);
    }
    None
}

/// Any audio ffmpeg reads, as 16 kHz mono samples: its first 10 minutes (a longer recording
/// would take gigabytes as samples).
fn decode(audio: &[u8]) -> Result<Vec<f32>, String> {
    let ffmpeg = crate::paths::find_program("ffmpeg").ok_or("this audio needs ffmpeg to be read, and it isn't installed")?;
    let mut child = Command::new(ffmpeg)
        .args(["-nostdin", "-loglevel", "error", "-i", "pipe:0", "-t", "600", "-f", "f32le", "-ac", "1", "-ar", "16000", "pipe:1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("ffmpeg didn't start: {e}"))?;
    let mut stdin = child.stdin.take().expect("piped");
    let audio = audio.to_vec();
    // (written from a thread: ffmpeg's output would fill its pipe while we still write)
    let writer = std::thread::spawn(move || stdin.write_all(&audio));
    let mut raw = Vec::new();
    let read = child.stdout.take().expect("piped").read_to_end(&mut raw);
    if read.is_err() {
        let _ = child.kill();
    }
    let _ = writer.join();
    let ok = child.wait().is_ok_and(|s| s.success());
    read.map_err(|e| e.to_string())?;
    if !ok {
        return Err("ffmpeg couldn't read this audio".to_owned());
    }
    Ok(raw.as_chunks::<4>().0.iter().map(|s| f32::from_le_bytes(*s)).collect())
}

/// What live dictation heard so far.
#[derive(Debug, PartialEq)]
pub enum Heard {
    /// All the words so far, the last ones still being guessed (they change as more is said).
    Words(String),
    /// It couldn't go on (no microphone, the model missing).
    Failed(String),
    /// Finished: the last `Words` stand.
    End,
}

/// The microphone heard as it is spoken; stopped with [`Live::stop`].
pub struct Live {
    recorder: Child,
}

/// Starts dictation in model `name`: the microphone (PipeWire, else ALSA) at once, the model
/// loaded beside it; what is heard goes to `out` as it comes. The recorder dies with loom.
pub fn listen(name: &str, language: &str, out: async_channel::Sender<Heard>) -> Result<Live, String> {
    if !ready(name) {
        return Err(format!("the {name} model isn't downloaded (Settings → Speech to text)"));
    }
    let tries: [(&str, &[&str]); 2] = [
        ("pw-record", &["--raw", "--rate", "16000", "--channels", "1", "--format", "f32", "-"]),
        ("arecord", &["-q", "-t", "raw", "-f", "FLOAT_LE", "-r", "16000", "-c", "1"]),
    ];
    let mut recorder = None;
    for (program, args) in tries {
        if crate::paths::find_program(program).is_none() {
            continue;
        }
        let mut command = Command::new(program);
        command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // SAFETY: prctl only, between fork and exec: loom gone, the recorder goes too.
        unsafe {
            std::os::unix::process::CommandExt::pre_exec(&mut command, || {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                Ok(())
            });
        }
        if let Ok(child) = command.spawn() {
            recorder = Some(child);
            break;
        }
    }
    let mut recorder = recorder.ok_or("no recorder found (pw-record or arecord)")?;
    let mic = recorder.stdout.take().expect("piped");
    let mut said = recorder.stderr.take().expect("piped");
    let (name, language) = (name.to_owned(), language.to_owned());
    std::thread::Builder::new()
        .name("loom-dictation".into())
        .spawn(move || {
            let ended = match hear(&name, &language, mic, &out) {
                Ok(()) => Heard::End,
                Err(why) => {
                    // (the recorder's own words, when it stopped at once: no PipeWire, no device)
                    let mut more = String::new();
                    let _ = said.by_ref().take(2000).read_to_string(&mut more);
                    let more = more.lines().find(|l| !l.trim().is_empty()).map(|l| format!(" ({})", l.trim())).unwrap_or_default();
                    crate::log::debug!("asr", "dictation: {why}{more}");
                    Heard::Failed(format!("{why}{more}"))
                }
            };
            let _ = out.send_blocking(ended);
        })
        .map_err(|e| e.to_string())?;
    Ok(Live { recorder })
}

/// The dictation's thread: `mic`'s samples through a live session until the recorder stops.
fn hear(name: &str, language: &str, mut mic: impl Read, out: &async_channel::Sender<Heard>) -> Result<(), String> {
    let models = load(name)?;
    let start = std::time::Instant::now();
    let options = tinyasr::Options { clock: Some(Box::new(move || start.elapsed().as_secs_f64())), ..Default::default() };
    let langs = langs(&models, language);
    let langs: Vec<&str> = langs.iter().map(String::as_str).collect();
    let mut session = tinyasr::Session::new(&models, &langs, options);
    let (mut done, mut open) = (Vec::<tinyasr::Word>::new(), Vec::<tinyasr::Word>::new());
    let mut said = String::new();
    // 100 ms of audio at a time; a sample cut between reads waits for the next.
    let (mut buf, mut have) = (vec![0u8; 6400], 0);
    let mut heard_any = false;
    loop {
        let n = mic.read(&mut buf[have..]).map_err(|e| format!("the microphone stopped: {e}"))?;
        let end = n == 0;
        have += n;
        let whole = have / 4 * 4;
        let samples: Vec<f32> = buf[..whole].as_chunks::<4>().0.iter().map(|s| f32::from_le_bytes(*s)).collect();
        buf.copy_within(whole..have, 0);
        have -= whole;
        heard_any |= !samples.is_empty();
        let events = if end { session.finish() } else { session.push(&samples) };
        for event in events {
            match event {
                tinyasr::Event::Commit(words) => {
                    done.extend(words);
                    open.clear();
                }
                tinyasr::Event::Replace(words) => done = words,
                tinyasr::Event::Partial { open: o, tail } => open = o.into_iter().chain(tail).collect(),
                _ => {}
            }
        }
        if end {
            open.clear();
        }
        let now = text(done.iter().chain(&open));
        if now != said {
            said = now;
            let _ = out.send_blocking(Heard::Words(said.clone()));
        }
        if end {
            return if heard_any { Ok(()) } else { Err("nothing was recorded (is a microphone connected?)".to_owned()) };
        }
    }
}

impl Live {
    /// Stops listening: what was said is finished and sent, then `Heard::End`.
    pub fn stop(&mut self) {
        // SAFETY: plain kill(2) on our own child, not yet waited for (its pid is not reused).
        unsafe { libc::kill(self.recorder.id() as i32, libc::SIGINT) };
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let _ = self.recorder.kill();
        let _ = self.recorder.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_model_has_a_hash_and_a_size() {
        assert!(MODELS.len() > 30);
        for (name, size, sha) in MODELS {
            assert!(*size > 1_000_000 && sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()), "{name}");
        }
        assert!(MODELS.iter().any(|m| m.0 == "en-fa") && MODELS.iter().any(|m| m.0 == "en-es-it-pt"));
    }

    #[test]
    fn its_own_recordings_are_read_and_others_are_not() {
        let silence = crate::stt::silence();
        assert_eq!(wav16k(&silence).map(|s| s.len()), Some(16_000));
        let mut stereo = silence.clone();
        stereo[22] = 2;
        assert_eq!(wav16k(&stereo), None, "two channels: for ffmpeg");
        assert_eq!(wav16k(b"OggS...."), None);
    }

    #[test]
    fn words_are_spaced_unless_they_join() {
        let w = |t: &str, join| tinyasr::Word { text: t.into(), start: 0., end: 0., join };
        assert_eq!(text(&[w("Hello,", false), w("world.", false)]), "Hello, world.");
        assert_eq!(text(&[w("你", false), w("好", true)]), "你好");
    }

    /// Real speech, by hand: `XDG_DATA_HOME=<a folder> LOOM_ASR_SPEECH=<a .flac of English
    /// speech saying "Quilter"> cargo test -p loom-core asr -- --ignored`.
    #[test]
    #[ignore = "downloads a 30 MB model; needs ffmpeg and LOOM_ASR_SPEECH"]
    fn speech_is_heard_live_and_whole() {
        let flac = std::fs::read(std::env::var("LOOM_ASR_SPEECH").expect("LOOM_ASR_SPEECH")).unwrap();
        download("en-fa", |_, _| {}).unwrap();
        assert!(ready("en-fa"));
        let whole = transcribe("en-fa", "", &flac).unwrap();
        assert!(whole.contains("Quilter"), "{whole}");
        let samples = decode(&flac).unwrap();
        let mic: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let (out, heard) = async_channel::unbounded();
        // (uneven reads; the language asked for in capitals)
        hear("en-fa", "EN", Dribble(&mic[..]), &out).unwrap();
        let said: Vec<Heard> = std::iter::from_fn(|| heard.try_recv().ok()).collect();
        assert!(said.len() > 1, "words come as they are heard: {said:?}");
        match said.last() {
            Some(Heard::Words(said)) => assert!(said.contains("Quilter"), "{said}"),
            other => panic!("{other:?}"),
        }
    }

    /// A microphone giving 1 to 4001 bytes a read (samples cut between reads).
    struct Dribble<'a>(&'a [u8]);

    impl Read for Dribble<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(self.0.len()).min(1 + self.0.len() % 4001);
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }
}
