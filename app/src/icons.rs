//! loom's few drawn icons (24 × 24 strokes, as the GTK window's symbolic ones), in any colour.

use std::sync::Arc;

use gpui::{Hsla, Image, ImageFormat, Img, img, prelude::*, px};

/// An icon's strokes (SVG path data, 24 × 24 box).
pub const PLUS: &str = "M12 5v14M5 12h14";
pub const TERMINAL: &str = "M4 5h16v14H4zM8 10l3 2.5L8 15M13 15h3";
pub const RUN: &str = "M8 5.5v13l10-6.5z";
// The gear and the book: Lucide's "settings" and "book-open" strokes (ISC licence, lucide.dev).
pub const GEAR: &str = "M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2zM12 9a3 3 0 1 0 0 6a3 3 0 1 0 0-6";
pub const BOOK: &str = "M2 3h6a4 4 0 0 1 4 4v14a3 3 0 0 0-3-3H2zM22 3h-6a4 4 0 0 0-4 4v14a3 3 0 0 1 3-3h7z";
pub const HELP: &str = "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18M9.2 9.2a2.9 2.9 0 0 1 5.6 1c0 1.9-2.8 2.4-2.8 4M12 17.2v.3";
pub const GRID: &str = "M4 4h6.5v6.5H4zM13.5 4H20v6.5h-6.5zM4 13.5h6.5V20H4zM13.5 13.5H20V20h-6.5z";
pub const FILE_PLUS: &str = "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5M12 11v6M9 14h6";
pub const FOLDER_PLUS: &str = "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM12 10v6M9 13h6";
pub const CHEVRON_DOWN: &str = "M6 9l6 6 6-6";
pub const CHEVRON_RIGHT: &str = "M9 6l6 6-6 6";
pub const UP: &str = "M6 15l6-6 6 6";
pub const CUP: &str = "M5 8h11v6a5 5 0 0 1-5 5h-1a5 5 0 0 1-5-5zM16 10h1.5a2.5 2.5 0 0 1 0 5H16M8 3v2M12 3v2";

/// `#rrggbb` of a colour (its alpha as the stroke's opacity).
fn hex(c: Hsla) -> (String, f32) {
    let rgb = c.to_rgb();
    let b = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    (format!("#{:02x}{:02x}{:02x}", b(rgb.r), b(rgb.g), b(rgb.b)), c.a)
}

/// The icons made: by strokes, colour and opacity (‰).
type Made = std::collections::HashMap<(&'static str, String, u32), Arc<Image>>;

thread_local! {
    /// Each icon made once per colour (drawn every frame, made the first time).
    static MADE: std::cell::RefCell<Made> = std::cell::RefCell::new(Made::new());
}

/// The icon of strokes `path` in `colour`, `size` pixels square.
pub fn icon(path: &'static str, colour: Hsla, size: f32) -> Img {
    let (fill, alpha) = hex(colour);
    let key = (path, fill, (alpha * 1000.0) as u32);
    let image = MADE.with_borrow_mut(|made| {
        made.entry(key.clone())
            .or_insert_with(|| {
                let svg = format!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="48" height="48"><path d="{path}" fill="none" stroke="{}" stroke-opacity="{alpha}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"#,
                    key.1
                );
                Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))
            })
            .clone()
    });
    img(image).size(px(size)).flex_shrink_0()
}

#[cfg(test)]
mod tests {
    #[test]
    fn colours_become_hex() {
        assert_eq!(super::hex(gpui::rgb(0x75c8fc).into()).0, "#75c8fc");
    }
}
