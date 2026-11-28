//! A key binding as people read it ("Ctrl+Shift+N", "Ctrl+B Z"), taken from the bindings
//! themselves, so a hint can't say one key while another works.
//!
//! As gpui-kit's `Kbd::binding_for_action` and `Kbd::format` (Longbridge, Apache-2.0), in loom's
//! key names (arrows as ↑↓←→, as the cheatsheet writes them).

use gpui::{Action, KeybindingKeystroke, Window};

/// The binding that runs `action` in the focused element's context, written out: a sequence's
/// keys apart by spaces. Of several, the shortest (loom binds chord aliases, Ctrl+B C, beside
/// the plain key, Ctrl+N), then the last bound (the highest precedence).
pub fn binding_for(action: &dyn Action, window: &Window) -> Option<String> {
    let bindings = window.bindings_for_action(action);
    // (of equally short ones, the last bound: the highest precedence, as GPUI's own lookup)
    let binding = bindings.iter().rev().min_by_key(|b| b.keystrokes().len())?;
    let keys: Vec<String> = binding.keystrokes().iter().map(format).collect();
    (!keys.is_empty()).then(|| keys.join(" "))
}

/// One keystroke: its modifiers (Ctrl, Alt, Shift, Super) then its key.
pub fn format(key: &KeybindingKeystroke) -> String {
    let m = key.modifiers();
    let mut parts: Vec<String> = [(m.control, "Ctrl"), (m.alt, "Alt"), (m.shift, "Shift"), (m.platform, "Super")]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, name)| name.to_owned())
        .collect();
    parts.push(key_name(key.key()));
    parts.join("+")
}

fn key_name(key: &str) -> String {
    match key {
        "escape" => "Esc".into(),
        "enter" => "Enter".into(),
        "backspace" => "Backspace".into(),
        "delete" => "Delete".into(),
        "space" => "Space".into(),
        "tab" => "Tab".into(),
        "pageup" => "PgUp".into(),
        "pagedown" => "PgDn".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        k if k.chars().count() == 1 => k.to_uppercase(),
        k => {
            let mut c = k.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn keys_named_as_people_read_them() {
        assert_eq!(super::key_name("n"), "N");
        assert_eq!(super::key_name("up"), "↑");
        assert_eq!(super::key_name("f2"), "F2");
        assert_eq!(super::key_name("home"), "Home");
    }
}
