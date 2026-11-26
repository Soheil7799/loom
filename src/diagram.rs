//! Diagrams in the chat: SVG drawn by GTK itself (librsvg, through gdk-pixbuf), Mermaid turned
//! into SVG first by loom-core (`diagram`: a headless run of the Chromium loom finds, offline).

use gtk::glib;
use gtk::prelude::*;

pub use loom_core::diagram::is_diagram;
use loom_core::diagram::mermaid;

/// A diagram is drawn at most this tall (an SVG can say any size it likes).
const TALLEST: i32 = 1600;

/// A drawn diagram's pixels (they cross threads; a texture is made of them on the main one).
pub struct Pixels {
    bytes: glib::Bytes,
    width: i32,
    height: i32,
    stride: usize,
    alpha: bool,
}

impl Pixels {
    /// As a texture, to show (on the main thread).
    pub fn texture(&self) -> gtk::gdk::Texture {
        let format = if self.alpha { gtk::gdk::MemoryFormat::R8g8b8a8 } else { gtk::gdk::MemoryFormat::R8g8b8 };
        gtk::gdk::MemoryTexture::new(self.width, self.height, format, &self.bytes, self.stride).upcast()
    }
}

/// A diagram's picture: SVG as it is, Mermaid turned into SVG first, at most `widest` wide and
/// `TALLEST` tall. Blocking (a browser may run): off the main thread.
pub fn picture(mermaid_code: bool, code: &str, widest: i32, dark: bool) -> Result<Pixels, String> {
    let svg = if mermaid_code { mermaid(code, dark)? } else { code.to_owned() };
    let pixbuf = decode(svg.as_bytes(), widest, TALLEST)?;
    Ok(Pixels { bytes: pixbuf.read_pixel_bytes(), width: pixbuf.width(), height: pixbuf.height(), stride: pixbuf.rowstride() as usize, alpha: pixbuf.has_alpha() })
}

/// `svg` drawn within `widest` x `tallest`, its shape kept: the size is set before anything
/// is drawn, so an SVG saying 30000 x 30000 costs no more than a small one.
fn decode(svg: &[u8], widest: i32, tallest: i32) -> Result<gtk::gdk_pixbuf::Pixbuf, String> {
    let loader = gtk::gdk_pixbuf::PixbufLoader::new();
    loader.connect_size_prepared(move |loader, width, height| {
        let scale = (f64::from(widest) / f64::from(width.max(1))).min(f64::from(tallest) / f64::from(height.max(1))).min(1.0);
        loader.set_size(((f64::from(width) * scale) as i32).max(1), ((f64::from(height) * scale) as i32).max(1));
    });
    let read = |e: glib::Error| format!("not a picture GTK can read ({e})");
    loader.write(svg).map_err(read)?;
    loader.close().map_err(read)?;
    loader.pixbuf().ok_or_else(|| "not a picture GTK can read".to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_svg_of_any_size_is_drawn_within_the_bounds() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="30000" height="30000"><rect width="30000" height="30000" fill="red"/></svg>"#;
        let picture = super::decode(svg, 600, 1600).unwrap();
        assert_eq!((picture.width(), picture.height()), (600, 600));
        let tall = br#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="40000"><rect width="200" height="40000"/></svg>"#;
        let picture = super::decode(tall, 600, 1600).unwrap();
        assert!(picture.height() <= 1600 && picture.width() <= 8, "{}x{}", picture.width(), picture.height());
    }

}
