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
    /// window uses (24 % accent: 1.4 to 1.7:1 off the surface; `fg` and `on_selected_quiet`
    /// on it above 4.5:1, tested below).
    pub fn selected(&self) -> Hsla {
        self.accent.opacity(0.24)
    }

    /// Secondary text (a time, a key, a branch) on a `selected` row: `quiet` falls under 4.5:1
    /// on that tint in light themes, this stays above it in all of them.
    pub fn on_selected_quiet(&self) -> Hsla {
        self.fg.opacity(0.8)
    }

    /// A row that failed or would destroy something, picked or not: 16 % err (its err text
    /// stays above 4.5:1 on it, where it falls under on `selected`).
    pub fn err_tint(&self) -> Hsla {
        self.err.opacity(0.16)
    }

    /// The keyboard-focus ring: the accent, softened in dark (where it still clears 3:1 on every
    /// surface); full in light, where 70 % falls under 3:1.
    pub fn ring(&self) -> Hsla {
        if self.window.l < 0.5 { self.accent.opacity(0.7) } else { self.accent }
    }

    /// A filled button under the pointer: its label's colour at 12 % over the fill, which itself
    /// never changes (ui-craft's control states), so the label keeps its contrast.
    pub fn filled_hover(fill: Hsla, label: Hsla) -> Hsla {
        fill.blend(label.opacity(0.12))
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

/// Whether the desktop asks for dark, from its portal; None when it doesn't answer in 300 ms.
/// GPUI says light until the portal's answer reaches it: the first frame can't go by that.
pub fn desktop_dark(cx: &App) -> Option<bool> {
    use ashpd::desktop::settings::{ColorScheme, Settings};
    let asked = cx.background_executor().spawn(async { Settings::new().await.ok()?.color_scheme().await.ok() });
    let scheme = cx.foreground_executor().block_with_timeout(std::time::Duration::from_millis(300), asked).ok().flatten()?;
    Some(matches!(scheme, ColorScheme::PreferDark))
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

    /// `top` (maybe translucent) as painted over the opaque `under`, as 8-bit sRGB.
    fn painted(top: Hsla, under: Hsla) -> [u8; 3] {
        let c = under.blend(top).to_rgb();
        [c.r, c.g, c.b].map(|v| (v * 255.0).round() as u8)
    }

    fn ratio(top: Hsla, under: Hsla) -> f32 {
        loom_proto::palette::contrast(painted(top, under), painted(under, under))
    }

    /// WCAG AA in every theme, dark and light, blends included: text 4.5:1, the focus ring and
    /// marks 3:1 (design review 2026-12-19). A palette change that breaks one fails here.
    #[test]
    fn every_theme_meets_aa() {
        let mut fails = Vec::new();
        for (id, ..) in THEMES {
            for dark in [true, false] {
                let t = Theme::named(id, dark);
                let mut need = |what: &str, top: Hsla, under: Hsla, min: f32| {
                    let r = ratio(top, under);
                    if r < min {
                        fails.push(format!("{id} {}: {what} {r:.2} < {min}", if dark { "dark" } else { "light" }));
                    }
                };
                let surfaces = [("window", t.window), ("sidebar", t.sidebar), ("pane", t.pane), ("bubble", t.bubble)];
                for (name, s) in surfaces {
                    for (role, c) in [("fg", t.fg), ("quiet", t.quiet), ("accent", t.accent), ("wait", t.wait), ("ok", t.ok), ("err", t.err)] {
                        need(&format!("{role} on {name}"), c, s, 4.5);
                    }
                    need(&format!("ring on {name}"), t.ring(), s, 3.0);
                    let picked = s.blend(t.selected());
                    need(&format!("fg on selected {name}"), t.fg, picked, 4.5);
                    need(&format!("on_selected_quiet on selected {name}"), t.on_selected_quiet(), picked, 4.5);
                    // (status marks and err-tinted rows live in lists and menus, never on a bubble)
                    if name == "bubble" {
                        continue;
                    }
                    for (role, c) in [("accent", t.accent), ("wait", t.wait), ("ok", t.ok), ("err", t.err)] {
                        need(&format!("{role} mark on selected {name}"), c, picked, 3.0);
                    }
                    let tinted = s.blend(t.err_tint());
                    for (role, c) in [("err", t.err), ("fg", t.fg), ("on_selected_quiet", t.on_selected_quiet())] {
                        need(&format!("{role} on err_tint {name}"), c, tinted, 4.5);
                    }
                }
                // Filled buttons: primary and danger, at rest and under the pointer.
                for (name, fill) in [("accent", t.accent), ("err", t.err)] {
                    need(&format!("on_accent on {name}"), t.on_accent, fill, 4.5);
                    need(&format!("on_accent on {name} hover"), t.on_accent, Theme::filled_hover(fill, t.on_accent), 4.5);
                }
            }
        }
        assert!(fails.is_empty(), "{}", fails.join("\n"));
        // The measure itself: white on dark Nocturne's err, the old close-button hover, was 2.68:1.
        assert!((ratio(gpui::white(), Theme::named("nocturne", true).err) - 2.68).abs() < 0.02);
    }

    #[test]
    fn the_scrim_is_deeper_in_dark() {
        for (id, ..) in THEMES {
            assert_eq!(Theme::named(id, true).scrim().a, 0.5, "{id}");
            assert_eq!(Theme::named(id, false).scrim().a, 0.32, "{id}");
        }
    }
}
