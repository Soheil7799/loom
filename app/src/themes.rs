//! The user's own themes, beside loom's: `<config>/loom/themes/<id>.toml`, each with a `name`
//! and a `[dark]` and a `[light]` table of the twelve roles (window, sidebar, pane, bubble,
//! line, fg, quiet, accent, on_accent, wait, ok, err), each `"#rrggbb"`. A file missing one,
//! or with one that isn't a colour, is left out (said in the debug log).

use loom_ui::theme::Theme;

/// Whether the desktop is dark, as the window last said (for the "System" mode).
pub struct SystemDark(pub bool);

impl gpui::Global for SystemDark {}

/// Whether `mode` ("dark", "light", or "" for the desktop's) draws dark. As gpui-kit's
/// `sync_system_appearance`, the desktop's is read from the window and followed live.
pub fn is_dark(mode: &str, cx: &gpui::App) -> bool {
    match mode {
        "light" => false,
        "dark" => true,
        _ => cx.try_global::<SystemDark>().is_none_or(|d| d.0),
    }
}

/// The roles, in the palettes' order.
pub const ROLES: [&str; 12] = ["window", "sidebar", "pane", "bubble", "line", "fg", "quiet", "accent", "on_accent", "wait", "ok", "err"];

/// One of the user's themes: its id (the file's name), its name, and its two palettes.
#[derive(Debug)]
pub struct UserTheme {
    pub id: String,
    pub name: String,
    dark: [String; 12],
    light: [String; 12],
}

/// A theme file's text as a theme (`id`), or what is wrong with it.
pub fn parse(id: &str, text: &str) -> Result<UserTheme, String> {
    let doc: toml::Table = text.parse().map_err(|e| format!("not TOML: {e}"))?;
    let palette = |side: &str| -> Result<[String; 12], String> {
        let table = doc.get(side).and_then(|t| t.as_table()).ok_or_else(|| format!("no [{side}] table"))?;
        let mut out: [String; 12] = Default::default();
        for (i, role) in ROLES.iter().enumerate() {
            let c = table.get(*role).and_then(|v| v.as_str()).ok_or_else(|| format!("[{side}] has no {role}"))?;
            if !(c.len() == 7 && c.starts_with('#') && u32::from_str_radix(&c[1..], 16).is_ok()) {
                return Err(format!("[{side}] {role} = \"{c}\" is not #rrggbb"));
            }
            out[i] = c.to_owned();
        }
        Ok(out)
    };
    let name = doc.get("name").and_then(|v| v.as_str()).unwrap_or(id).to_owned();
    Ok(UserTheme { id: id.to_owned(), name, dark: palette("dark")?, light: palette("light")? })
}

/// Every good theme file in the user's themes folder, by name.
pub fn user_themes() -> Vec<UserTheme> {
    let dir = loom_core::paths::config_dir().join("loom/themes");
    let Ok(entries) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut out: Vec<UserTheme> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .filter_map(|p| {
            let id = p.file_stem()?.to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&p).ok()?;
            parse(&id, &text).map_err(|why| loom_core::log::write("themes", &format!("{}: {why}", p.display()))).ok()
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// The theme `id`, dark or light: the user's of that id, else loom's (Nocturne when neither).
pub fn theme(id: &str, dark: bool) -> Theme {
    // loom's own: no folder read (this is asked on every change of the settings).
    if loom_proto::palette::THEMES.iter().any(|t| t.0 == id) {
        return Theme::named(id, dark);
    }
    match user_themes().into_iter().find(|t| t.id == id) {
        Some(t) => t.theme(dark),
        None => Theme::named(id, dark),
    }
}

impl UserTheme {
    /// Its dark or light palette, as a theme.
    pub fn theme(&self, dark: bool) -> Theme {
        let p = if dark { &self.dark } else { &self.light };
        Theme::from_roles(&std::array::from_fn(|i| p[i].as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_file_needs_every_role_as_a_colour() {
        let roles = |c: &str| ROLES.iter().map(|r| format!("{r} = \"{c}\"")).collect::<Vec<_>>().join("\n");
        let good = format!("name = \"Mine\"\n[dark]\n{}\n[light]\n{}\n", roles("#101010"), roles("#f0f0f0"));
        let t = parse("mine", &good).unwrap();
        assert_eq!((t.id.as_str(), t.name.as_str(), t.dark[0].as_str(), t.light[11].as_str()), ("mine", "Mine", "#101010", "#f0f0f0"));
        let missing = good.replace("err = \"#f0f0f0\"", "");
        assert!(parse("x", &missing).unwrap_err().contains("no err"));
        let bad = good.replacen("#101010", "blue", 1);
        assert!(parse("x", &bad).unwrap_err().contains("not #rrggbb"));
    }
}
