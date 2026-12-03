//! The terminal font's families: a Pango font list read and changed, fontconfig's mono
//! families listed.

/// The first family of a Pango font list ("JetBrains Mono, Vazirmatn 10": JetBrains Mono).
pub(super) fn first_family(font: &str) -> &str {
    let families = font.rsplit_once(' ').filter(|(_, size)| size.parse::<f32>().is_ok()).map_or(font, |(f, _)| f);
    families.split(',').next().unwrap_or_default().trim()
}

/// `font` with `family` first: its fallbacks and size kept.
pub(super) fn with_family(font: &str, family: &str) -> String {
    let (families, size) = font.rsplit_once(' ').filter(|(_, size)| size.parse::<f32>().is_ok()).map_or((font, None), |(f, s)| (f, Some(s)));
    let rest = families.split_once(',').map(|(_, rest)| format!(",{rest}")).unwrap_or_default();
    match size {
        Some(size) => format!("{family}{rest} {size}"),
        None => format!("{family}{rest}"),
    }
}

/// The monospaced families in `fc-list : family spacing`'s lines (mono and dual width), each
/// by its first name, emoji and symbol fonts left out.
pub(super) fn mono_families(listed: &str) -> Vec<String> {
    let mut families: Vec<String> = listed
        .lines()
        .filter_map(|line| line.split_once(":spacing="))
        .filter(|(_, spacing)| matches!(spacing.trim(), "90" | "100"))
        // fc-list escapes - , : and \ in names ("Vazir Code FD\-WOL"): the backslashes go.
        .filter_map(|(names, _)| names.split(',').next().map(|n| unescape(n.trim())))
        .filter(|name| !name.is_empty() && !name.contains("Emoji") && !name.contains("Symbol"))
        .collect();
    families.sort_by_key(|f| f.to_lowercase());
    families.dedup();
    families
}

/// A name as fontconfig wrote it, its escaping backslashes taken out.
pub(super) fn unescape(name: &str) -> String {
    let mut out = String::new();
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        out.extend(if c == '\\' { chars.next() } else { Some(c) });
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_terminal_font_keeps_its_fallbacks_and_size() {
        assert_eq!(super::first_family("JetBrains Mono, Vazirmatn 10"), "JetBrains Mono");
        assert_eq!(super::with_family("JetBrains Mono, Vazirmatn 10", "Iosevka"), "Iosevka, Vazirmatn 10");
        assert_eq!(super::with_family("Fira Code 11", "Iosevka"), "Iosevka 11");
        assert_eq!(super::with_family("Monospace", "Iosevka"), "Iosevka");
        let listed = "JetBrains Mono,JetBrains Mono NL:spacing=100\nDejaVu Sans\nNoto Color Emoji:spacing=100\nFira Code:spacing=90\nJetBrains Mono:spacing=100\n";
        assert_eq!(super::mono_families(listed), ["Fira Code", "JetBrains Mono"]);
    }

    #[test]
    fn font_names_lose_fontconfigs_escapes() {
        assert_eq!(super::unescape("Vazir Code FD\\-WOL"), "Vazir Code FD-WOL");
        assert_eq!(super::unescape("Plain"), "Plain");
    }
}
