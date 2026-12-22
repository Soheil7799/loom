//! Icons for files by their kind: Catppuccin's file icons (MIT, data/icons/LICENSE-catppuccin),
//! in its Mocha colours on dark and its Latte ones on light. A file's icon comes from its whole name
//! (Cargo.toml, Dockerfile), else its extension, else the plain file icon; every folder has the
//! plain folder icon (its name says what it is).

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use serde_json::Value;

/// The set as Catppuccin ships it (its Macchiato colours; `COLOURS` swaps them).
static SET: &str = include_str!("../../data/icons/catppuccin.json");

/// Macchiato's colours, and those in their place on dark (Mocha's) and on light (Latte's, the
/// ones under 3:1 on loom's light themes darkened until they reach it: tested below).
const COLOURS: &[(&str, &str, &str)] = &[
    ("#cad3f5", "#cdd6f4", "#4c4f69"), // text
    ("#8aadf4", "#89b4fa", "#1e66f5"), // blue
    ("#eed49f", "#f9e2af", "#b67418"), // yellow
    ("#a6da95", "#a6e3a1", "#3c9528"), // green
    ("#f5a97f", "#fab387", "#e45401"), // peach
    ("#8087a2", "#7f849c", "#7f8296"), // overlay 1
    ("#ed8796", "#f38ba8", "#d20f39"), // red
    ("#c6a0f6", "#cba6f7", "#8839ef"), // mauve
    ("#91d7e3", "#89dceb", "#038cc2"), // sky
    ("#7dc4e4", "#74c7ec", "#1d90a4"), // sapphire
    ("#f5bde6", "#f5c2e7", "#e13eb6"), // pink
    ("#8bd5ca", "#94e2d5", "#179198"), // teal
    ("#ee99a0", "#eba0ac", "#e64553"), // maroon
    ("#b7bdf8", "#b4befe", "#5f77fd"), // lavender
    ("#f4dbd6", "#f5e0dc", "#d0634b"), // rosewater
    ("#f0c6c6", "#f2cdcd", "#d65d5d"), // flamingo
];

/// Whole names (lowercase) with an icon of their own.
const NAMES: &[(&str, &str)] = &[
    ("cargo.toml", "cargo"),
    ("cargo.lock", "cargo-lock"),
    ("package.json", "package-json"),
    ("package-lock.json", "npm-lock"),
    ("pnpm-lock.yaml", "pnpm-lock"),
    ("yarn.lock", "yarn-lock"),
    ("bun.lockb", "bun-lock"),
    ("bun.lock", "bun-lock"),
    ("deno.lock", "deno-lock"),
    ("flake.lock", "nix-lock"),
    ("go.mod", "go-mod"),
    ("go.sum", "go-mod"),
    ("tsconfig.json", "typescript-config"),
    ("jsconfig.json", "javascript-config"),
    ("dockerfile", "docker"),
    ("containerfile", "docker"),
    ("docker-compose.yml", "docker-compose"),
    ("docker-compose.yaml", "docker-compose"),
    ("compose.yml", "docker-compose"),
    ("compose.yaml", "docker-compose"),
    (".dockerignore", "docker-ignore"),
    (".gitignore", "git"),
    (".gitattributes", "git"),
    (".gitmodules", "git"),
    (".editorconfig", "editorconfig"),
    (".envrc", "envrc"),
    ("makefile", "makefile"),
    ("gnumakefile", "makefile"),
    ("justfile", "just"),
    (".justfile", "just"),
    ("license", "license"),
    ("licence", "license"),
    ("copying", "license"),
    ("todo", "todo"),
    ("todo.md", "todo"),
    ("readme", "readme"),
    ("changelog", "changelog"),
    ("codeowners", "codeowners"),
    (".prettierrc", "prettier"),
    ("vite.config.ts", "vite"),
    ("vite.config.js", "vite"),
    ("tailwind.config.js", "tailwind"),
    ("tailwind.config.ts", "tailwind"),
    ("robots.txt", "robots"),
    ("favicon.ico", "favicon"),
];

/// Extensions (lowercase) whose icon has another name than themselves.
const EXTENSIONS: &[(&str, &str)] = &[
    ("rs", "rust"),
    ("md", "markdown"),
    ("markdown", "markdown"),
    ("mdx", "markdown-mdx"),
    ("py", "python"),
    ("pyc", "python-compiled"),
    ("ts", "typescript"),
    ("mts", "typescript"),
    ("cts", "typescript"),
    ("tsx", "typescript-react"),
    ("js", "javascript"),
    ("mjs", "javascript"),
    ("cjs", "javascript"),
    ("jsx", "javascript-react"),
    ("sh", "bash"),
    ("zsh", "bash"),
    ("fish", "bash"),
    ("yml", "yaml"),
    ("h", "c-header"),
    ("hh", "cpp-header"),
    ("hpp", "cpp-header"),
    ("cc", "cpp"),
    ("cxx", "cpp"),
    ("scss", "sass"),
    ("htm", "html"),
    ("kt", "kotlin"),
    ("kts", "kotlin"),
    ("rb", "ruby"),
    ("ex", "elixir"),
    ("exs", "elixir"),
    ("hs", "haskell"),
    ("cs", "csharp"),
    ("ps1", "powershell"),
    ("bat", "batch"),
    ("cmd", "batch"),
    ("sql", "database"),
    ("db", "database"),
    ("sqlite", "database"),
    ("txt", "text"),
    ("env", "env"),
    ("ini", "config"),
    ("conf", "config"),
    ("cfg", "config"),
    ("tex", "latex"),
    ("typ", "typst"),
    ("wasm", "web-assembly"),
    ("patch", "diff"),
    ("pem", "certificate"),
    ("crt", "certificate"),
    ("key", "key"),
    ("pub", "key"),
    ("doc", "ms-word"),
    ("docx", "ms-word"),
    ("odt", "ms-word"),
    ("xls", "ms-excel"),
    ("xlsx", "ms-excel"),
    ("ods", "ms-excel"),
    ("ppt", "ms-powerpoint"),
    ("pptx", "ms-powerpoint"),
    ("exe", "exe"),
    ("bin", "binary"),
    ("so", "binary"),
    ("o", "binary"),
    ("a", "binary"),
    ("jar", "java-jar"),
    ("ttf", "font"),
    ("otf", "font"),
    ("woff", "font"),
    ("woff2", "font"),
    ("png", "image"),
    ("jpg", "image"),
    ("jpeg", "image"),
    ("gif", "image"),
    ("webp", "image"),
    ("avif", "image"),
    ("bmp", "image"),
    ("ico", "image"),
    ("mp3", "audio"),
    ("wav", "audio"),
    ("ogg", "audio"),
    ("flac", "audio"),
    ("opus", "audio"),
    ("m4a", "audio"),
    ("mp4", "video"),
    ("mkv", "video"),
    ("webm", "video"),
    ("mov", "video"),
    ("avi", "video"),
    ("tar", "zip"),
    ("gz", "zip"),
    ("tgz", "zip"),
    ("xz", "zip"),
    ("zst", "zip"),
    ("bz2", "zip"),
    ("7z", "zip"),
    ("rar", "zip"),
    ("jsonl", "json"),
    ("jsonc", "json"),
    ("json5", "json"),
    ("lock", "lock"),
    ("vim", "vim"),
];

/// Each icon's SVG body and size, read from the set when first wanted.
fn icons() -> &'static HashMap<String, (String, u64, u64)> {
    static BODIES: OnceLock<HashMap<String, (String, u64, u64)>> = OnceLock::new();
    BODIES.get_or_init(bodies)
}

fn bodies() -> HashMap<String, (String, u64, u64)> {
    let Ok(set) = serde_json::from_str::<Value>(SET) else { return HashMap::new() };
    let (width, height) = (set["width"].as_u64().unwrap_or(16), set["height"].as_u64().unwrap_or(16));
    let Some(icons) = set["icons"].as_object() else { return HashMap::new() };
    icons
        .iter()
        .filter_map(|(name, icon)| Some((name.clone(), (icon["body"].as_str()?.to_owned(), icon["width"].as_u64().unwrap_or(width), icon["height"].as_u64().unwrap_or(height)))))
        .collect()
}

/// The icon's name in the set for a file or a folder.
pub fn name_for(path: &Path, is_dir: bool) -> String {
    if is_dir {
        return "folder".to_owned();
    }
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if let Some((_, icon)) = NAMES.iter().find(|(n, _)| *n == name) {
        return (*icon).to_owned();
    }
    let extension = name.rsplit_once('.').map(|(_, e)| e).filter(|_| !name.starts_with('.') || name.matches('.').count() > 1).unwrap_or("");
    // .env, .env.local: settings, whatever comes after.
    if name == ".env" || name.starts_with(".env.") {
        return "env".to_owned();
    }
    // README.md, LICENSE-MIT, CHANGELOG.txt: by what the name starts with, for prose and names
    // without an extension (licenses.rs stays Rust).
    let stem = name.split('.').find(|s| !s.is_empty()).unwrap_or("");
    let prose = matches!(extension, "" | "md" | "markdown" | "txt" | "rst" | "adoc" | "org");
    if prose {
        for (start, icon) in [("readme", "readme"), ("license", "license"), ("licence", "license"), ("changelog", "changelog"), ("contributing", "contributing")] {
            if stem.starts_with(start) {
                return icon.to_owned();
            }
        }
    }
    if let Some((_, icon)) = EXTENSIONS.iter().find(|(e, _)| *e == extension) {
        return (*icon).to_owned();
    }
    // Many icons are named as their extension (go, lua, toml, json, zig…).
    if !extension.is_empty() && icons().contains_key(extension) {
        return extension.to_owned();
    }
    // Dockerfile.dev, Dockerfile-prod: Docker, unless its extension says otherwise (Dockerfile.md).
    if stem.starts_with("dockerfile") || stem.starts_with("containerfile") {
        return "docker".to_owned();
    }
    "file".to_owned()
}

/// Icon `name`'s whole SVG, in the colours for a dark or a light window (None: not in the set).
pub fn svg(name: &str, dark: bool) -> Option<String> {
    let (body, w, h) = icons().get(name)?;
    let body = COLOURS.iter().fold(body.clone(), |b, (from, night, day)| b.replace(from, if dark { night } else { day }));
    Some(format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">{body}</svg>"#))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_get_their_kind_of_icon() {
        let icon = |name: &str| name_for(Path::new(name), false);
        assert_eq!(icon("Cargo.toml"), "cargo");
        assert_eq!(icon("main.rs"), "rust");
        assert_eq!(icon("README.md"), "readme");
        assert_eq!(icon("LICENSE-MIT"), "license");
        assert_eq!(icon(".env.local"), "env");
        assert_eq!(icon("environment.ts"), "typescript");
        assert_eq!(icon("x.toml"), "toml");
        assert_eq!(icon("x.go"), "go");
        assert_eq!(icon("photo.JPG"), "image");
        assert_eq!(icon("mystery.qqq"), "file");
        assert_eq!(icon("env.d.ts"), "typescript");
        assert_eq!(icon("licenses.rs"), "rust");
        assert_eq!(icon("readme_parser.py"), "python");
        assert_eq!(icon("CHANGELOG.md"), "changelog");
        assert_eq!(icon("Dockerfile.dev"), "docker");
        assert_eq!(icon("dockerfile_gen.py"), "python");
        assert_eq!(icon("Dockerfile-prod"), "docker");
        assert_eq!(icon("Containerfile.prod"), "docker");
        assert_eq!(icon("Dockerfile.md"), "markdown");
        assert_eq!(name_for(Path::new("src"), true), "folder");
        // Every icon named in the tables is in the set.
        for (_, name) in NAMES.iter().chain(EXTENSIONS) {
            assert!(icons().contains_key(*name), "{name}");
        }
        // Mocha's or Latte's colours only: no Macchiato one left in an icon.
        for (dark, peach) in [(true, "#fab387"), (false, "#e45401")] {
            let rust = svg("rust", dark).unwrap();
            assert!(COLOURS.iter().all(|(from, ..)| !rust.contains(from)) && rust.contains(peach), "{rust}");
        }
    }

    #[test]
    fn icons_show_on_every_theme() {
        let rgb = |c: &str| [1, 3, 5].map(|i| u8::from_str_radix(&c[i..i + 2], 16).unwrap());
        for (id, _, night, day) in loom_proto::palette::THEMES {
            for (_, on_dark, on_light) in COLOURS {
                // window, sidebar, pane: what a file's row sits on.
                for (icon, surface) in night[..3].iter().map(|s| (on_dark, s)).chain(day[..3].iter().map(|s| (on_light, s))) {
                    let ratio = loom_proto::palette::contrast(rgb(icon), rgb(surface));
                    assert!(ratio >= 3.0, "{id}: {icon} on {surface} is {ratio:.2}:1");
                }
            }
        }
    }
}
