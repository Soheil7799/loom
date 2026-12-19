//! loom's own colours, as data any window turns into its toolkit's.

/// One palette: window, sidebar, pane, bubble, line, fg, quiet, accent, accentfg, wait, ok, err.
pub type Palette = [&'static str; 12];

/// loom's own themes, dark and light (their colour-blind checks were made when they were
/// chosen; their text and focus contrast is tested in loom-ui's theme.rs). Nocturne is loom/default.
pub const THEMES: &[(&str, &str, Palette, Palette)] = &[
    // Nocturne: navy with its blue taken down and warm-white text (dark), linen and ink
    // (light); the glacier accent and the gold stay (2026-11-30, warmer: design review).
    ("nocturne", "Nocturne", ["#111a27", "#0d141f", "#162130", "#1f2e44", "#2c3746", "#ece8e1", "#a7aeb8", "#75c8fc", "#00111e", "#fec84b", "#60db89", "#fd7277"],
        ["#f3f0ea", "#ebe7df", "#fbfaf7", "#e9e3d6", "#dcd6cb", "#1c2129", "#52575f", "#0067ab", "#fafcfe", "#826000", "#00733a", "#92002c"]),
    ("klein", "Klein", ["#111315", "#0c0d10", "#18191d", "#162a67", "#2d2f32", "#e8e9eb", "#a9abaf", "#7099ff", "#060e25", "#febf32", "#56d57b", "#f9667c"],
        ["#f2f3f6", "#eceef1", "#fafbfd", "#dbe6ff", "#d7d9dc", "#1d1f23", "#62656b", "#1b3ce3", "#fafcff", "#875d00", "#007635", "#9b0038"]),
    ("kingfisher", "Kingfisher", ["#0f1315", "#0a0e10", "#151a1d", "#00354b", "#2b3032", "#e7eaeb", "#a6acaf", "#43c0f3", "#00121b", "#fea92f", "#5edb81", "#fa6891"],
        ["#f0f4f6", "#eaeff1", "#f9fbfd", "#cdeefd", "#d5dadc", "#1a2023", "#60696d", "#006a8e", "#f9fcfe", "#935a00", "#007635", "#990047"]),
    ("emerald", "Emerald", ["#0f1413", "#0a0e0d", "#151b1a", "#003a2a", "#2a312f", "#e7eae9", "#a6acab", "#37d59f", "#00140b", "#ffbe3d", "#84de70", "#f86f87"],
        ["#f0f5f3", "#eaefed", "#f9fcfb", "#cef4e3", "#d5dad9", "#1a211f", "#626b68", "#007152", "#f9fdfb", "#8c6100", "#317720", "#9b0038"]),
    ("peony", "Peony", ["#151113", "#100c0e", "#1c181a", "#4d1e31", "#322e30", "#ebe8ea", "#aea9ab", "#f478ab", "#1f0510", "#fdce3e", "#5edb81", "#fd736f"],
        ["#f6f2f4", "#f0ecee", "#fcfafb", "#fcdfe8", "#dcd8d9", "#221e20", "#6b6467", "#b9186d", "#fefbfc", "#7f6200", "#007635", "#8a021c"]),
];

/// WCAG 2's contrast ratio of two colours (1 to 21).
pub fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
    let luminance = |c: [u8; 3]| {
        let lin = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
    };
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}
