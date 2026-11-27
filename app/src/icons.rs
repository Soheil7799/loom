//! loom's icons: Lucide's (ISC licence, assets/icons/LICENSE-lucide), built into the binary
//! and drawn as vectors (`svg()`), tinted by the colour they're given, sharp at any size.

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
    WORKSHOP = "bot",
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
    SHIELD = "shield",
    JOBS = "layers",
    PALETTE = "palette",
    SPARKLES = "sparkles",
    SLIDERS = "sliders-horizontal",
    PUZZLE = "puzzle",
    SEND = "send",
    PHONE = "smartphone",
    MIC = "mic",
    CHEVRON_DOWN = "chevron-down",
    CHEVRON_RIGHT = "chevron-right",
    UP = "arrow-up",
    CUP = "coffee",
}

/// The app's assets: the icons above.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<std::borrow::Cow<'static, [u8]>>> {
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
