//! Links and pasted paths: a link opened (a file in the agent's folder, or the browser),
//! and a paste that names files.

use super::*;

impl Chat {
    /// What a row asked for.
    /// The folder this chat's agent works in.
    pub(super) fn agent_cwd(&self) -> Option<std::path::PathBuf> {
        let id = self.agent?.to_string();
        self.agents.as_ref()?.items().iter().find(|a| a["id"].as_str() == Some(id.as_str())).and_then(|a| a["cwd"].as_str().map(std::path::PathBuf::from))
    }

    /// A link in the chat clicked: a web address in the browser; a file (`loom-file:` a path,
    /// `file://`, or a relative link: from the agent's folder; `~/` from home) in the files
    /// panel, at its `:line`.
    pub(super) fn open_link(&mut self, link: &str, cx: &mut Context<Self>) {
        if link.starts_with("http://") || link.starts_with("https://") || link.starts_with("mailto:") {
            return cx.open_url(link);
        }
        let cwd = self.agent_cwd();
        if let Some((path, line)) = file_link(link, cwd.as_deref()) {
            cx.emit(OpenFile(path.to_string_lossy().into_owned(), line));
        }
    }
}

/// Paths a paste names, if it is nothing else: every line an absolute path or a file:// link
/// (percent-encoded, as file managers copy them) to a file or folder that is there.
pub(super) fn pasted_files(text: &str) -> Option<Vec<std::path::PathBuf>> {
    let decode = |s: &str| -> Option<String> {
        let (mut out, mut bytes) = (Vec::new(), s.bytes());
        while let Some(b) = bytes.next() {
            if b == b'%' {
                let hex = [bytes.next()?, bytes.next()?];
                out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
            } else {
                out.push(b);
            }
        }
        String::from_utf8(out).ok()
    };
    let paths: Vec<std::path::PathBuf> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| match l.strip_prefix("file://") {
            // file://host/path: only this machine's (no host, or localhost).
            Some(rest) => decode(rest.strip_prefix("localhost").unwrap_or(rest)).filter(|p| p.starts_with('/')).map(Into::into),
            None => l.starts_with('/').then(|| l.into()),
        })
        .collect::<Option<_>>()?;
    (!paths.is_empty() && paths.iter().all(|p| p.exists())).then_some(paths)
}

/// The file a chat link names, absolute, and its line: `loom-file:src/a.rs:42`, `file:///x`, a
/// plain relative or absolute path; relative ones from `cwd`, `~/` from home. None: not a file
/// link (another scheme), or relative with no folder to start from.
pub(super) fn file_link(link: &str, cwd: Option<&std::path::Path>) -> Option<(std::path::PathBuf, Option<usize>)> {
    let path = link.strip_prefix("loom-file:").or_else(|| link.strip_prefix("file://")).unwrap_or(link);
    if path.contains("://") || path.starts_with("mailto:") {
        return None;
    }
    // `src/a.rs:42:7`: line 42 (the first number after the path), the column dropped.
    let (mut path, mut line) = (path, None);
    while let Some((head, tail)) = path.rsplit_once(':') {
        if tail.is_empty() || !tail.chars().all(|c| c.is_ascii_digit()) {
            break;
        }
        line = tail.parse::<usize>().ok().filter(|l| *l > 0);
        path = head;
    }
    let path = std::path::Path::new(path);
    if let Ok(rest) = path.strip_prefix("~") {
        return Some((loom_core::paths::home().join(rest), line));
    }
    let path = if path.is_absolute() { path.to_path_buf() } else { cwd?.join(path) };
    Some((path, line))
}

#[cfg(test)]
mod link_tests {
    use super::file_link;
    use std::path::{Path, PathBuf};

    #[test]
    fn a_chat_link_names_its_file() {
        let cwd = Some(Path::new("/w/p"));
        assert_eq!(file_link("loom-file:src/a.rs:42", cwd), Some((PathBuf::from("/w/p/src/a.rs"), Some(42))));
        assert_eq!(file_link("loom-file:src/a.rs:42:7", cwd), Some((PathBuf::from("/w/p/src/a.rs"), Some(42))));
        assert_eq!(file_link("loom-file:/etc/hosts", cwd), Some((PathBuf::from("/etc/hosts"), None)));
        assert_eq!(file_link("file:///tmp/x.md", cwd), Some((PathBuf::from("/tmp/x.md"), None)));
        assert_eq!(file_link("../b.rs", cwd), Some((PathBuf::from("/w/p/../b.rs"), None)));
        assert_eq!(file_link("a.rs:0", cwd), Some((PathBuf::from("/w/p/a.rs"), None)));
        assert_eq!(file_link("docs/a.md", None), None);
        assert_eq!(file_link("ftp://x/y", cwd), None);
        assert!(file_link("loom-file:~/n.md", cwd).unwrap().0.ends_with("n.md"));
    }

    #[test]
    fn files_copied_in_a_file_manager_paste_as_files() {
        use super::pasted_files;
        let dir = std::env::temp_dir().join(format!("loom-paste-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a b.png"), dir.join("c.txt"));
        std::fs::write(&a, "x").unwrap();
        std::fs::write(&b, "x").unwrap();
        let uri = format!("file://{}/a%20b.png", dir.display());
        assert_eq!(pasted_files(&format!("{uri}\r\n{}\n", b.display())), Some(vec![a.clone(), b.clone()]));
        assert_eq!(pasted_files(&format!("file://localhost{}/c.txt", dir.display())), Some(vec![b.clone()]));
        assert_eq!(pasted_files(&format!("{} and more", b.display())), None, "a sentence stays text");
        assert_eq!(pasted_files(&format!("{}/gone.md", dir.display())), None);
        assert_eq!(pasted_files("file://other-host/etc/hosts"), None);
        assert_eq!(pasted_files("src/main.rs"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
