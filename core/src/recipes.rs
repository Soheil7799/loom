//! Recipes: prompts in steps, saved as Markdown files in ~/.config/loom/recipes (one file
//! each, named as the recipe, its steps between lines of `---`), run on an agent one step per
//! turn (`run_recipe`: the next goes when the turn before it ends; Esc ends the recipe).
//! Lines at the top, between a first line of `---` and the next (front matter), may settle how
//! it runs unattended (unattended.rs).

use std::path::PathBuf;

use crate::unattended::Bounds;

/// Made the first time, as an example: a review, fixed, then reviewed again. Its first lines
/// show the optional header, the commands left commented out (nothing runs unless the user
/// asks for it; a recipe without a header runs as before).
const EXAMPLE: &str = "---
# Optional lines between the first two ---, for running it unattended (take the # off to use one):
# verify: cargo test   (run in the agent's folder after the last step; exit 0 passes)
# max-turns: 6         (stop after 6 turns: the steps still to go are dropped)
# max-minutes: 30      (stop after 30 minutes: the turn under way too)
# quiet: yes           (no notice when no file changed and verify passed)
quiet: no
---
Review the changes on this branch for bugs, risks and code that isn't needed (use /ponytail-review if you have it). Report what you find; don't fix anything yet.
---
Fix what the review found that is worth fixing, then run the tests.
---
Review the changes again (use /code-review if you have it): what did the fixes break or miss?
---
Fix what that found, run the tests, and commit.
";

pub fn folder() -> PathBuf {
    crate::paths::config_dir().join("loom/recipes")
}

/// Every recipe, by name: how it runs and its steps. The folder, with the example, made the
/// first time.
pub fn list() -> Vec<(String, Bounds, Vec<String>)> {
    let dir = folder();
    if !dir.exists() && std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(dir.join("Review, fix, review again.md"), EXAMPLE);
    }
    let mut all: Vec<(String, Bounds, Vec<String>)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .filter_map(|p| {
            let (bounds, steps) = read(&std::fs::read_to_string(&p).ok()?);
            Some((p.file_stem()?.to_string_lossy().into_owned(), bounds, steps))
        })
        .filter(|(_, _, steps)| !steps.is_empty())
        .collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

/// A recipe's steps: the text between lines of `---`, each trimmed, empty ones left out.
pub fn steps(text: &str) -> Vec<String> {
    let mut steps = vec![String::new()];
    for line in text.lines() {
        if line.trim() == "---" {
            steps.push(String::new());
        } else if let Some(step) = steps.last_mut() {
            step.push_str(line);
            step.push('\n');
        }
    }
    steps.into_iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect()
}

/// A recipe file: its header (the first section, if it has one of `verify:`, `max-turns:`, `max-minutes:`,
/// `quiet:` and nothing but those and `#` comments) and its steps.
pub fn read(text: &str) -> (Bounds, Vec<String>) {
    let mut steps = steps(text);
    // Front matter only (the file opens with a `---` line): a first step that happens to
    // read "verify: the tests pass" stays a step, never a command.
    let fenced = text.lines().find(|l| !l.trim().is_empty()).is_some_and(|l| l.trim() == "---");
    match steps.first().filter(|_| fenced).and_then(|first| header(first)) {
        Some(bounds) => {
            steps.remove(0);
            (bounds, steps)
        }
        None => (Bounds::default(), steps),
    }
}

/// A section as header lines, or None if any line in it is something else (then it is a
/// step: prose that happens to start with "verify:" is never run as a command).
fn header(section: &str) -> Option<Bounds> {
    let mut bounds = Bounds::default();
    let mut keys = 0;
    for line in section.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        keys += 1;
        let (key, value) = line.split_once(':')?;
        let value = value.trim();
        match key.trim() {
            "verify" if !value.is_empty() => bounds.verify = Some(value.to_owned()),
            "max-turns" => bounds.max_turns = Some(value.parse().ok().filter(|n| (1..=crate::unattended::MOST_TURNS as u32).contains(n))?),
            "max-minutes" => bounds.max_minutes = Some(value.parse().ok().filter(|n| (1..=crate::unattended::MOST_MINUTES as u32).contains(n))?),
            "quiet" => bounds.quiet = matches!(value, "yes" | "true" | "on"),
            _ => return None,
        }
    }
    // (a first step of only a Markdown heading stays a step)
    (keys > 0).then_some(bounds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_what_lies_between_the_rules() {
        assert_eq!(read(EXAMPLE), (Bounds::default(), steps(EXAMPLE)[1..].to_vec()), "the example's header settles nothing");
        assert_eq!(read(EXAMPLE).1.len(), 4);
        assert_eq!(steps("one\n\n---\n---\n  two\nlines \n---\n"), vec!["one".to_owned(), "two\nlines".to_owned()]);
        assert!(steps("").is_empty());
    }

    #[test]
    fn a_header_settles_the_run_and_prose_stays_a_step() {
        let (bounds, steps) = read("---\nverify: cargo test\nmax-turns: 6\nmax-minutes: 45\nquiet: yes\n---\nFix it\n");
        assert_eq!(bounds, Bounds { verify: Some("cargo test".into()), max_turns: Some(6), max_minutes: Some(45), quiet: true });
        assert_eq!(steps, vec!["Fix it".to_owned()]);
        assert_eq!(read("---\nmax-turns: 2\n---\nGo\n").0.max_turns, Some(2), "front-matter style");
        assert_eq!(read("verify: the tests pass and nothing else broke\n---\nCommit it\n").0, Bounds::default(), "no front matter: a step");
        assert_eq!(read("---\nmax-turns: 5000\n---\nGo").0, Bounds::default(), "a cap loomd refuses: a step");
        let prose = "---\nverify: the tests pass\nthen commit\n---\nNext\n";
        assert_eq!(read(prose), (Bounds::default(), vec!["verify: the tests pass\nthen commit".to_owned(), "Next".to_owned()]));
        assert_eq!(read("---\nmax-turns: lots\n---\nGo").0, Bounds::default(), "an unreadable cap: a step, nothing settled");
        assert_eq!(read("Fix it\n").1, vec!["Fix it".to_owned()]);
        assert_eq!(read("# Review\n---\nGo").1.len(), 2, "a heading alone is a step");
    }
}
