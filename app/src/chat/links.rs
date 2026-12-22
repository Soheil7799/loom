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
    /// panel, at its `:line`; a folder selected in the panel's tree.
    pub(super) fn open_link(&mut self, link: &str, cx: &mut Context<Self>) {
        if leaves_loom(link) {
            return cx.open_url(link);
        }
        let cwd = self.agent_cwd();
        if let Some((path, line)) = file_link(link, cwd.as_deref()) {
            // shortcut: blocking stat on the main thread; move to background_spawn if remote mounts matter
            if path.is_dir() {
                cx.emit(RevealFile(path));
            } else {
                cx.emit(OpenFile(path, line));
            }
        }
    }

    /// The menu of the link under `at` in message `n` (a web or file link), if there is one
    /// there: the link's commands, then the message's.
    pub(super) fn link_menu(&mut self, n: usize, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let link = self.sel.borrow().link_at(at);
        link.is_some_and(|link| self.open_link_menu(link, n, at, false, window, cx))
    }

    /// The menu of the link the selection starts on (a found match), by the keyboard (Menu,
    /// Shift+F10): links take no focus of their own. Elsewhere the key goes on.
    pub(super) fn keyed_link_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let under = {
            let sel = self.sel.borrow();
            sel.selection().and_then(|s| {
                let start = s.ordered().0;
                let painted = sel.painted(&start.seg)?;
                let quad = *painted.highlight(s.range_in(&start.seg, painted.text())?).first()?;
                sel.link_at(quad.center()).map(|link| (link, start.seg.0, quad.bottom_left()))
            })
        };
        let from_find = self.finding_focused(window, cx);
        if !under.is_some_and(|(link, n, at)| self.open_link_menu(link, n, at, from_find, window, cx)) {
            cx.propagate();
        }
    }

    /// `from_find`: opened from the find box, which gets the focus back.
    fn open_link_menu(&mut self, link: String, n: usize, at: Point<Pixels>, from_find: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let cwd = self.agent_cwd();
        let (kind, target) = if is_web(&link) {
            (LinkKind::Web, None)
        } else {
            let Some((path, line)) = file_link(&link, cwd.as_deref()) else { return false };
            // shortcut: blocking stat on the main thread; move to background_spawn if remote mounts matter
            let kind = match std::fs::metadata(&path) {
                Ok(m) if m.is_dir() => LinkKind::Folder,
                Ok(_) => LinkKind::File,
                Err(_) => LinkKind::Missing,
            };
            (kind, Some((path, line)))
        };
        let relative = target.as_ref().zip(cwd.as_deref()).and_then(|((p, _), cwd)| p.strip_prefix(cwd).ok()).map(|p| p.display().to_string());
        let program = kind == LinkKind::File && target.as_ref().is_some_and(|(p, _)| runs_program(p));
        let (hosted, agent) = (self.opens_links, self.agent);
        let this = cx.entity().downgrade();
        let name = target.as_ref().and_then(|(p, _)| p.file_name()).map_or_else(|| link.clone(), |n| n.to_string_lossy().into_owned());
        let menu = cx.new(|cx| {
            let mut menu = loom_ui::menu::Menu::new(format!("{name}'s menu"), window, cx);
            for item in link_items(kind, relative.is_some(), hosted) {
                let Some(item) = item else {
                    menu = menu.section();
                    continue;
                };
                // A program's asks its owner first: with none, not offered.
                if item == LinkItem::OpenWithApp && program && !hosted {
                    continue;
                }
                let (this, link, target, relative) = (this.clone(), link.clone(), target.clone(), relative.clone());
                let line = target.as_ref().and_then(|(_, l)| *l);
                let path = move || target.as_ref().map(|(p, _)| p.clone()).unwrap_or_default();
                let copy = |text: String| move |_: &mut Window, cx: &mut App| cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                menu = match item {
                    LinkItem::OpenInLoom => menu.item(item.label(), loom_ui::menu::on(&this, move |_, _, cx| cx.emit(OpenFile(path(), line)))),
                    // A program the agent named runs only once the user says so.
                    LinkItem::OpenWithApp if program => menu.item(item.label(), loom_ui::menu::on(&this, move |_, _, cx| cx.emit(ConfirmOpen(path())))),
                    LinkItem::OpenWithApp | LinkItem::OpenInFileManager => menu.item(item.label(), move |_, cx| cx.open_with_system(&path())),
                    LinkItem::ShowInFiles => menu.item(item.label(), loom_ui::menu::on(&this, move |_, _, cx| cx.emit(RevealFile(path())))),
                    LinkItem::ShowInFileManager => menu.item(item.label(), move |_, cx| cx.reveal_path(&path())),
                    LinkItem::CopyPath => menu.item(item.label(), copy(path().display().to_string())),
                    LinkItem::CopyRelative => menu.item(item.label(), copy(relative.unwrap_or_default())),
                    LinkItem::CopyName => menu.item(item.label(), copy(path().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())),
                    LinkItem::OpenInBrowser => menu.item(item.label(), loom_ui::menu::on(&this, move |_, _, cx| cx.emit(OpenInBrowser(agent, link.clone())))),
                    LinkItem::OpenInDefaultBrowser => menu.item(item.label(), move |_, cx| cx.open_url(&link)),
                    LinkItem::CopyLink => menu.item(item.label(), copy(link)),
                };
                if kind == LinkKind::Missing && !item.copies() {
                    menu = menu.enabled(false);
                    if item == LinkItem::OpenInLoom || (!hosted && item == LinkItem::OpenWithApp) {
                        menu = menu.detail("File not found");
                    }
                }
            }
            self.message_items(n, &this, menu.section())
        });
        loom_ui::menu::show(self, |v| &mut v.option_menu, menu, at, window, cx, move |v, window, cx| match (&v.finding, from_find) {
            (Some(input), true) => input.read(cx).focus_handle(cx).focus(window, cx),
            _ => v.focus(window, cx),
        });
        true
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

/// Whether loom gives `link` to the system as it is: web and mail addresses. Any other one an
/// agent wrote (`file:`, an app's own scheme) may start a program.
fn leaves_loom(link: &str) -> bool {
    is_web(link) || link.starts_with("mailto:")
}

/// A link in a file or note opened outside loom, by the chat's rule; one it refuses is said so.
pub(crate) fn open_outside(link: &str, cx: &mut App) {
    if leaves_loom(link) {
        cx.open_url(link);
    } else {
        conn::tell(&format!("Not opened: {link}. Only web and mail links open from a file"));
    }
}

/// File `path`, that a link in a note names, opened with its app, unless that may run a program.
pub(crate) fn open_linked_file(path: &std::path::Path, cx: &mut App) {
    if runs_program(path) {
        conn::tell(&format!("Not opened: {} is a program. Open it from the Files panel if you trust it", path.display()));
    } else {
        cx.open_with_system(path);
    }
}

fn is_web(link: &str) -> bool {
    link.starts_with("http://") || link.starts_with("https://")
}

/// What a link names, for its menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum LinkKind {
    Web,
    File,
    Folder,
    /// A file link to a path that is not there (now).
    Missing,
}

/// A command of a link's menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum LinkItem {
    OpenInLoom,
    OpenWithApp,
    ShowInFiles,
    ShowInFileManager,
    OpenInFileManager,
    CopyPath,
    CopyRelative,
    CopyName,
    OpenInBrowser,
    OpenInDefaultBrowser,
    CopyLink,
}

impl LinkItem {
    fn label(self) -> &'static str {
        match self {
            LinkItem::OpenInLoom => "Open in loom",
            LinkItem::OpenWithApp => "Open with the default app",
            LinkItem::ShowInFiles => "Show in the Files panel",
            LinkItem::ShowInFileManager => "Show in the file manager",
            LinkItem::OpenInFileManager => "Open in the file manager",
            LinkItem::CopyPath => "Copy path",
            LinkItem::CopyRelative => "Copy path relative to the project",
            LinkItem::CopyName => "Copy name",
            LinkItem::OpenInBrowser => "Open in loom's browser",
            LinkItem::OpenInDefaultBrowser => "Open in the default browser",
            LinkItem::CopyLink => "Copy link",
        }
    }

    /// Copies text only: it works for a path that is gone too.
    fn copies(self) -> bool {
        matches!(self, LinkItem::CopyPath | LinkItem::CopyRelative | LinkItem::CopyName | LinkItem::CopyLink)
    }
}

/// A link's menu, in order (`None`: a line between sections). `in_project`: the path lies in
/// the agent's folder, so it has a path relative to it; `hosted`: the chat's owner opens files
/// and pages in loom (the items that need it are left out otherwise).
pub(super) fn link_items(kind: LinkKind, in_project: bool, hosted: bool) -> Vec<Option<LinkItem>> {
    use LinkItem::*;
    let items = match kind {
        LinkKind::Web => vec![Some(OpenInBrowser), Some(OpenInDefaultBrowser), None, Some(CopyLink)],
        LinkKind::Folder => vec![Some(ShowInFiles), Some(OpenInFileManager), None, Some(CopyPath)],
        LinkKind::File | LinkKind::Missing => {
            let mut items = vec![Some(OpenInLoom), Some(OpenWithApp), None, Some(ShowInFiles), Some(ShowInFileManager), None, Some(CopyPath)];
            if in_project {
                items.push(Some(CopyRelative));
            }
            items.push(Some(CopyName));
            items
        }
    };
    items.into_iter().filter(|i| hosted || !matches!(i, Some(OpenInLoom | ShowInFiles | OpenInBrowser))).collect()
}

/// Whether opening `path` with its app may run a program: an execute bit, or a launcher's or
/// script's extension.
pub(super) fn runs_program(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    const PROGRAMS: [&str; 12] = ["desktop", "exe", "msi", "bat", "cmd", "sh", "appimage", "jar", "run", "com", "ps1", "scr"];
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
    // shortcut: blocking stat on the main thread; move to background_spawn if remote mounts matter
    ext.is_some_and(|e| PROGRAMS.contains(&e.as_str())) || std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

/// `path` with `.` dropped and `..` taking off the part before it, without asking the disk.
fn normalize(path: &std::path::Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// The file a chat link names, absolute (`.` and `..` resolved), and its line:
/// `loom-file:src/a.rs:42`, `file:///x`, a plain relative or absolute path; relative ones from `cwd`, `~/` from home. None: not a file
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
    let path = if let Ok(rest) = path.strip_prefix("~") {
        loom_core::paths::home().join(rest)
    } else if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd?.join(path)
    };
    Some((normalize(&path), line))
}

#[cfg(test)]
mod link_tests {
    use super::{file_link, leaves_loom};
    use std::path::{Path, PathBuf};

    #[test]
    fn a_chat_link_names_its_file() {
        let cwd = Some(Path::new("/w/p"));
        let at = |p: &str, line| Some((PathBuf::from(p), line));
        assert_eq!(file_link("loom-file:src/a.rs:42", cwd), at("/w/p/src/a.rs", Some(42)));
        assert_eq!(file_link("loom-file:src/a.rs:42:7", cwd), at("/w/p/src/a.rs", Some(42)));
        assert_eq!(file_link("loom-file:/etc/hosts", cwd), at("/etc/hosts", None));
        assert_eq!(file_link("file:///tmp/x.md", cwd), at("/tmp/x.md", None));
        assert_eq!(file_link("../b.rs", cwd), at("/w/b.rs", None));
        assert_eq!(file_link("./src/../a.rs", cwd), at("/w/p/a.rs", None));
        assert_eq!(file_link("a.rs:0", cwd), at("/w/p/a.rs", None));
        // `..` out of the folder: not in it, so no path relative to it.
        assert!(file_link("../p2/x", cwd).unwrap().0.strip_prefix("/w/p").is_err());
        assert_eq!(file_link("docs/a.md", None), None);
        assert_eq!(file_link("ftp://x/y", cwd), None);
        assert!(file_link("loom-file:~/n.md", cwd).unwrap().0.ends_with("n.md"));
    }

    #[test]
    fn a_link_menu_offers_what_its_kind_can_do() {
        use super::{LinkItem::*, LinkKind, link_items};
        let items = |kind, in_project, hosted| link_items(kind, in_project, hosted).into_iter().flatten().collect::<Vec<_>>();
        assert_eq!(items(LinkKind::Web, true, true), [OpenInBrowser, OpenInDefaultBrowser, CopyLink]);
        assert_eq!(items(LinkKind::Folder, true, true), [ShowInFiles, OpenInFileManager, CopyPath]);
        assert_eq!(items(LinkKind::File, true, true), [OpenInLoom, OpenWithApp, ShowInFiles, ShowInFileManager, CopyPath, CopyRelative, CopyName]);
        assert_eq!(items(LinkKind::File, false, true), [OpenInLoom, OpenWithApp, ShowInFiles, ShowInFileManager, CopyPath, CopyName]);
        // A path that is gone: the same items, only the copies usable (the menu dims the rest).
        let usable: Vec<_> = items(LinkKind::Missing, false, true).into_iter().filter(|i| i.copies()).collect();
        assert_eq!(usable, [CopyPath, CopyName]);
        // A chat whose owner opens nothing in loom (a subagent's): only what works without it.
        assert_eq!(items(LinkKind::File, false, false), [OpenWithApp, ShowInFileManager, CopyPath, CopyName]);
        assert_eq!(items(LinkKind::Web, false, false), [OpenInDefaultBrowser, CopyLink]);
    }

    #[test]
    fn programs_are_told_apart_from_documents() {
        // (and links: only the web and mail go to the system as they are)
        assert!(["https://example.com", "http://example.com", "mailto:a@example.com"].into_iter().all(leaves_loom));
        assert!(!["file:///tmp/x.desktop", "steam://run/1", "javascript:alert(1)", "/tmp/x.sh", ""].into_iter().any(leaves_loom));
        use super::runs_program;
        use std::os::unix::fs::PermissionsExt as _;
        for name in ["a.desktop", "setup.EXE", "x.AppImage", "run.sh", "t.ps1", "b.jar"] {
            assert!(runs_program(Path::new(name)), "{name}");
        }
        for name in ["notes.md", "a.rs", "photo.png", "Makefile"] {
            assert!(!runs_program(Path::new(name)), "{name}");
        }
        let dir = std::env::temp_dir().join(format!("loom-runs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tool = dir.join("tool");
        std::fs::write(&tool, "#!/bin/sh\n").unwrap();
        assert!(!runs_program(&tool));
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(runs_program(&tool), "an execute bit");
        std::fs::remove_dir_all(&dir).unwrap();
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
