//! loom's colours in GPUI: one of its palettes (loom-proto), dark or light, as named roles.

use gpui::{App, Global, Hsla};
use loom_proto::palette::{Palette, THEMES};

/// A palette's colours by role.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub window: Hsla,
    pub sidebar: Hsla,
    pub pane: Hsla,
    pub bubble: Hsla,
    pub line: Hsla,
    pub fg: Hsla,
    pub quiet: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    pub wait: Hsla,
    pub ok: Hsla,
    pub err: Hsla,
}

impl Global for Theme {}

impl Theme {
    /// loom's theme `id` ("nocturne", "klein"…), dark or light; Nocturne when `id` is not one.
    pub fn named(id: &str, dark: bool) -> Theme {
        let (_, _, night, day) = THEMES.iter().find(|t| t.0 == id).unwrap_or(&THEMES[0]);
        Theme::from_palette(if dark { night } else { day })
    }

    fn from_palette(p: &Palette) -> Theme {
        Theme::from_roles(p)
    }

    /// A theme from its twelve roles' colours (`#rrggbb`), in the palettes' order: window,
    /// sidebar, pane, bubble, line, fg, quiet, accent, accent's text, wait, ok, err.
    pub fn from_roles(p: &[&str; 12]) -> Theme {
        let c = |i: usize| hex(p[i]);
        Theme {
            window: c(0),
            sidebar: c(1),
            pane: c(2),
            bubble: c(3),
            line: c(4),
            fg: c(5),
            quiet: c(6),
            accent: c(7),
            on_accent: c(8),
            wait: c(9),
            ok: c(10),
            err: c(11),
        }
    }

    /// What is selected or focused in a list, a menu or a nav: the one strength the whole
    /// window uses (24 % accent: 1.7:1 off the surface, text on it well above 4.5:1).
    pub fn selected(&self) -> Hsla {
        self.accent.opacity(0.24)
    }

    /// Under the pointer: one step off whatever it sits on, the same everywhere.
    pub fn hover(&self) -> Hsla {
        self.fg.opacity(0.06)
    }

    /// Held down: a step past hover.
    pub fn pressed(&self) -> Hsla {
        self.fg.opacity(0.10)
    }

    /// What dims the window under a dialog or an overlay: one value everywhere, deeper in dark
    /// (a light dim on a dark window doesn't show).
    pub fn scrim(&self) -> Hsla {
        gpui::black().opacity(if self.window.l < 0.5 { 0.5 } else { 0.32 })
    }

    /// The app's theme (set at start with `cx.set_global`).
    pub fn of(cx: &App) -> Theme {
        *cx.global::<Theme>()
    }
}

/// `#rrggbb` as a colour (black when it isn't one: the palettes are fixed data, tested below).
fn hex(text: &str) -> Hsla {
    let n = text.strip_prefix('#').and_then(|h| u32::from_str_radix(h, 16).ok()).unwrap_or(0);
    gpui::rgb(n).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_palette_colour_is_hex() {
        for (id, _, night, day) in THEMES {
            for c in night.iter().chain(day) {
                assert!(c.len() == 7 && c.starts_with('#') && u32::from_str_radix(&c[1..], 16).is_ok(), "{id}: {c}");
            }
        }
        assert_eq!(Theme::named("nope", true), Theme::named("nocturne", true));
    }

    #[test]
    fn the_scrim_is_deeper_in_dark() {
        for (id, ..) in THEMES {
            assert_eq!(Theme::named(id, true).scrim().a, 0.5, "{id}");
            assert_eq!(Theme::named(id, false).scrim().a, 0.32, "{id}");
        }
    }
}
