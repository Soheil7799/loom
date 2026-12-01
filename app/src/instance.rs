//! One window per app id: launching `loom` again hands its arguments to the running window
//! (which comes to the front) and exits. The running window listens on a socket beside loomd's,
//! in the user's own folder (0700, as loomd's), so only the user's processes reach it.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

/// The running window's socket for `app_id`.
pub fn socket_path(app_id: &str) -> PathBuf {
    let api = loom_core::api::socket::socket_path(app_id);
    let stem = api.file_stem().map_or("loom".into(), |s| s.to_string_lossy().replace("-api", ""));
    api.with_file_name(format!("{stem}-gpui-window.sock"))
}

/// Hands `args` to a window already running on `path`; false when none answers.
// shortcut: this launch's XDG_ACTIVATION_TOKEN / DESKTOP_STARTUP_ID aren't handed over (GPUI
// uses only its own process's startup token, with no way to activate a window with another),
// so a compositor strict on focus stealing may not raise loom's window; pass them once GPUI can.
pub fn hand_over(path: &Path, args: &[String]) -> bool {
    let Ok(mut stream) = UnixStream::connect(path) else { return false };
    let line = serde_json::to_string(args).unwrap_or_default();
    writeln!(stream, "{line}").is_ok()
}

/// Listens on `path` for later launches' arguments (in a thread of its own); each comes on the
/// returned channel.
pub fn listen(path: &Path) -> std::io::Result<async_channel::Receiver<Vec<String>>> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    // A socket left by a window that died: nobody answers on it (hand_over failed), so it goes.
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    let (tx, rx) = async_channel::unbounded();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            // A client that says nothing must not hold up every later launch.
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
            let mut line = String::new();
            if BufReader::new(stream).read_line(&mut line).is_ok()
                && let Ok(args) = serde_json::from_str::<Vec<String>>(&line)
                && tx.send_blocking(args).is_err()
            {
                return;
            }
        }
    });
    Ok(rx)
}

/// `loom launcher`'s argument: the window opens its launcher (launcher.rs).
pub const LAUNCHER: &str = "launcher";

/// What a launch hands the window: `launcher` alone for `loom launcher`, else its folders
/// (absolute, so a folder is never taken for it).
pub fn message(args: &[String], cwd: &Path) -> Vec<String> {
    if args.first().is_some_and(|a| a == LAUNCHER) {
        return vec![LAUNCHER.to_owned()];
    }
    folders(args, cwd).iter().map(|p| p.to_string_lossy().into_owned()).collect()
}

/// The folders among a launch's arguments, made absolute against `cwd`.
pub fn folders(args: &[String], cwd: &Path) -> Vec<PathBuf> {
    args.iter().filter(|a| !a.starts_with("--")).map(|a| cwd.join(a)).filter(|p| p.is_dir()).filter_map(|p| p.canonicalize().ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_launch_hands_its_arguments_over() {
        let dir = std::env::temp_dir().join(format!("loom-instance-{}", std::process::id()));
        let path = dir.join("w.sock");
        assert!(!hand_over(&path, &["x".into()]), "nobody listens yet");
        let rx = listen(&path).unwrap();
        assert!(hand_over(&path, &["/tmp".into(), "--gallery".into()]));
        assert_eq!(rx.recv_blocking().unwrap(), vec!["/tmp".to_owned(), "--gallery".to_owned()]);
        assert_eq!(folders(&["/tmp".into(), "--gallery".into(), "/no/such".into()], Path::new("/")), vec![Path::new("/tmp").canonicalize().unwrap()]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn loom_launcher_asks_for_the_launcher_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("loom-launcher-{}", std::process::id()));
        // A folder called "launcher" where it runs: still the launcher, the folder not opened.
        std::fs::create_dir_all(dir.join(LAUNCHER)).unwrap();
        assert_eq!(message(&[LAUNCHER.into()], &dir), [LAUNCHER]);
        assert_eq!(message(&[LAUNCHER.into(), ".".into()], &dir), [LAUNCHER]);
        // Named as a folder ("./launcher") or after another one: a folder, sent absolute.
        let opened = message(&["./launcher".into()], &dir);
        assert_eq!(opened, [dir.join(LAUNCHER).canonicalize().unwrap().to_string_lossy()]);
        assert!(message(&[".".into(), LAUNCHER.into()], &dir).iter().all(|m| m.starts_with('/')));
        let _ = std::fs::remove_dir_all(dir);
    }
}
