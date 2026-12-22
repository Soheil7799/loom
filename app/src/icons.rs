//! loom's icons: Lucide's (ISC licence, assets/icons/LICENSE-lucide), and a few drawn for
//! loom in Lucide's style (GPL-3.0-or-later, loom's own: fox, tail, the mark-* marks), built into the
//! binary and drawn as vectors (`svg()`), tinted by the colour they're given, sharp at any size.

use gpui::{AssetSource, Hsla, SharedString, Svg, prelude::*, px, svg};

/// Each icon by its asset path (a file in assets/icons, Lucide's name).
macro_rules! icons {
    ($($name:ident = $file:literal),* $(,)?) => {
        $(pub const $name: &str = concat!("icons/", $file, ".svg");)*
        /// Every icon's path and its file's bytes.
        const ALL: &[(&str, &[u8])] = &[$((concat!("icons/", $file, ".svg"), include_bytes!(concat!("../assets/icons/", $file, ".svg")))),*];
    };
}

icons! {
    PLUS = "plus",
    FOLDER_PLUS = "folder-plus",
    FILE_PLUS = "file-plus",
    TERMINAL = "square-terminal",
    RUN = "play",
    GEAR = "settings",
    HELP = "circle-help",
    WORKSHOP = "fox",
    NOTES = "notebook-pen",
    GRID = "layout-grid",
    CHANGES = "file-diff",
    FILES = "folder-tree",
    GRAPH = "git-graph",
    WIDGETS = "blocks",
    SCRIBE = "feather",
    VAULT = "library",
    TOPICS = "tags",
    HISTORY = "history",
    CLOSE = "x",
    MINIMIZE = "minus",
    MAXIMIZE = "square",
    RESTORE = "copy",
    SHIELD = "shield",
    JOBS = "layers",
    GLOBE = "globe",
    PICK = "square-dashed-mouse-pointer",
    BACK = "arrow-left",
    FORWARD = "arrow-right",
    RELOAD = "rotate-cw",
    EXTERNAL = "external-link",
    PALETTE = "palette",
    TAIL = "tail",
    SLIDERS = "sliders-horizontal",
    SEND = "send",
    PHONE = "smartphone",
    MIC = "mic",
    PAPERCLIP = "paperclip",
    CHEVRON_DOWN = "chevron-down",
    CHEVRON_RIGHT = "chevron-right",
    UP = "arrow-up",
    CUP = "coffee",
    // Home's widgets
    BELL = "bell",
    CLOCK = "clock",
    CIRCLE_CHECK = "circle-check",
    CHART = "chart-column",
    GAUGE = "gauge",
    TODO = "list-checks",
    GRIP = "grip-horizontal",
    // loom's own marks (breathing while something works: motion::breathing)
    MARK_RING = "mark-ring",
    MARK_DOT = "mark-dot",
    MARK_SQUARE = "mark-square",
    // each agent state's own shape (agents/chrome.rs: Mark)
    MARK_DASHED = "mark-dashed",
    MARK_CHECK = "mark-check",
    MARK_MOON = "mark-moon",
    MARK_DIAMOND = "mark-diamond",
    MARK_ASK = "mark-ask",
    MARK_CROSS = "mark-cross",
}

const FILE_ICONS: &str = "file-icons/";

/// The icon of a file's kind (or a folder's), in its own colours, `size` px square.
pub fn file_icon(path: &std::path::Path, is_dir: bool, size: f32) -> gpui::Img {
    let name = loom_core::file_icons::name_for(path, is_dir);
    gpui::img(gpui::ImageSource::Resource(gpui::Resource::Embedded(format!("{FILE_ICONS}{name}.svg").into()))).size(px(size)).flex_shrink_0()
}

/// The app's assets: the icons above.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        // A file's kind: Catppuccin's icon, made from the set (loom-core's file_icons).
        if let Some(name) = path.strip_prefix(FILE_ICONS).and_then(|p| p.strip_suffix(".svg")) {
            return Ok(loom_core::file_icons::svg(name).map(|svg| std::borrow::Cow::Owned(svg.into_bytes())));
        }
        Ok(ALL.iter().find(|(p, _)| *p == path).map(|(_, bytes)| std::borrow::Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(ALL.iter().filter(|(p, _)| p.starts_with(path)).map(|(p, _)| SharedString::from(*p)).collect())
    }
}

/// The icon `path` (one of the constants above) in `colour`, `size` pixels square.
pub fn icon(path: &'static str, colour: Hsla, size: f32) -> Svg {
    svg().path(path).text_color(colour).size(px(size)).flex_shrink_0()
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_icon_is_a_built_in_svg() {
        for (path, bytes) in super::ALL {
            assert!(path.starts_with("icons/") && std::str::from_utf8(bytes).unwrap().contains("<svg"), "{path}");
        }
    }
}
