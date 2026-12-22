//! loom's icons: Lucide's (ISC licence, data/licenses/ISC-lucide.txt), and a few drawn for
//! loom in Lucide's style (GPL-3.0-or-later, loom's own: fox, the mark-* marks), built into the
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
    GEAR = "settings",
    HELP = "circle-help",
    WORKSHOP = "fox",
    NOTES = "notebook-pen",
    BOARD = "square-kanban",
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
    CLAUDE = "bot",
    OUTSIDE = "app-window",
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
    BELL_OFF = "bell-off",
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

/// The icon of a file's kind (or a folder's), in its own colours for `theme` (dark or light:
/// in its asset path, as GPUI keeps a picture by its path), `size` px square.
pub fn file_icon(path: &std::path::Path, is_dir: bool, size: f32, theme: &loom_ui::theme::Theme) -> gpui::Img {
    let name = loom_core::file_icons::name_for(path, is_dir);
    let side = if theme.window.l < 0.5 { "dark" } else { "light" };
    gpui::img(gpui::ImageSource::Resource(gpui::Resource::Embedded(format!("{FILE_ICONS}{side}/{name}.svg").into()))).size(px(size)).flex_shrink_0()
}

/// The app's assets: the icons above.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        // A file's kind: Catppuccin's icon, made from the set (loom-core's file_icons).
        if let Some((side, name)) = path.strip_prefix(FILE_ICONS).and_then(|p| p.strip_suffix(".svg")?.split_once('/')) {
            return Ok(loom_core::file_icons::svg(name, side == "dark").map(|svg| std::borrow::Cow::Owned(svg.into_bytes())));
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
            let svg = std::str::from_utf8(bytes).unwrap();
            assert!(path.starts_with("icons/") && svg.contains("<svg"), "{path}");
            // One set to the eye: Lucide's grid and loom's stroke, tinted by the text colour (the marks are filled shapes on a grid of their own).
            if !path.contains("/mark-") {
                for part in [r#"viewBox="0 0 24 24""#, r#"stroke-width="1.75""#, r#"stroke="currentColor""#] {
                    assert!(svg.contains(part), "{path}: no {part}");
                }
            }
        }
        assert!(super::ALL.iter().any(|(path, _)| *path == loom_ui::menu::CHECK), "a menu's check is one of them");
    }
}
