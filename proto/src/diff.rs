//! Diffs as hunks of numbered lines: from two texts (an agent's edit), or read from `git diff`
//! (a file's changes). Each line keeps its number on the old side, the new side, or both,
//! and a hunk its colours once worked out (`colour`), so a window draws them without
//! highlighting again on every frame.

use crate::blocks::{Run, highlight};

/// One line of a hunk: '-' removed, '+' added, ' ' kept; its numbers on each side (from 1).
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub sign: char,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

/// A run of changed lines with the kept lines around them; `head` as git writes it
/// ("@@ -3,4 +3,5 @@ fn main").
#[derive(Clone, Debug, PartialEq)]
pub struct Hunk {
    pub head: String,
    pub lines: Vec<Line>,
    /// Each line's coloured runs, once `colour` ran (empty before).
    pub runs: Vec<Vec<Run>>,
}

/// Lines kept around each change.
pub const CONTEXT: usize = 3;

/// The hunks turning `old` into `new`, `context` kept lines around each change.
pub fn hunks(old: &str, new: &str, context: usize) -> Vec<Hunk> {
    // A last line without its newline is the same line as with it (an edit's old text often
    // ends without one).
    let ended = |t: &str| if t.is_empty() || t.ends_with('\n') { t.to_owned() } else { format!("{t}\n") };
    let (old, new) = (ended(old), ended(new));
    let diff = similar::TextDiff::from_lines(&old, &new);
    diff.grouped_ops(context)
        .into_iter()
        .map(|group| {
            let mut lines = Vec::new();
            for op in &group {
                for change in diff.iter_changes(op) {
                    let sign = match change.tag() {
                        similar::ChangeTag::Delete => '-',
                        similar::ChangeTag::Insert => '+',
                        similar::ChangeTag::Equal => ' ',
                    };
                    let number = |n: Option<usize>| n.map(|n| n as u32 + 1);
                    lines.push(Line { sign, old: number(change.old_index()), new: number(change.new_index()), text: change.value().trim_end_matches(['\n', '\r']).to_owned() });
                }
            }
            let first = |pick: fn(&Line) -> Option<u32>| lines.iter().find_map(pick).unwrap_or(0);
            let count = |sign: char| lines.iter().filter(|l| l.sign == sign || l.sign == ' ').count();
            let head = format!("@@ -{},{} +{},{} @@", first(|l| l.old), count('-'), first(|l| l.new), count('+'));
            Hunk { head, lines, runs: Vec::new() }
        })
        .collect()
}

/// The hunks of a unified diff (`git diff`'s text, one or more files): the lines after each
/// `@@` head, numbered from it. File headers and anything else are skipped.
pub fn parse_unified(diff: &str) -> Vec<Hunk> {
    let mut out: Vec<Hunk> = Vec::new();
    let (mut old, mut new) = (0u32, 0u32);
    for line in diff.lines() {
        if let Some(head) = line.strip_prefix("@@ ") {
            // "-3,4 +3,5 @@ …": where each side starts.
            let start = |side: char| head.split_whitespace().find_map(|w| w.strip_prefix(side)).and_then(|w| w.split(',').next()?.parse::<u32>().ok()).unwrap_or(1);
            (old, new) = (start('-'), start('+'));
            out.push(Hunk { head: line.to_owned(), lines: Vec::new(), runs: Vec::new() });
            continue;
        }
        let Some(hunk) = out.last_mut() else { continue };
        if line.starts_with("diff ") || line.starts_with("--- ") || line.starts_with("+++ ") || line.starts_with("index ") {
            continue;
        }
        let (sign, text) = match line.chars().next() {
            Some(c @ ('+' | '-' | ' ')) => (c, &line[1..]),
            Some('\\') => continue, // "\ No newline at end of file"
            _ => (' ', line),
        };
        let (o, n) = match sign {
            '-' => (Some(old), None),
            '+' => (None, Some(new)),
            _ => (Some(old), Some(new)),
        };
        // (saturating: a head numbered near u32's end must not panic)
        old = old.saturating_add(u32::from(o.is_some()));
        new = new.saturating_add(u32::from(n.is_some()));
        hunk.lines.push(Line { sign, old: o, new: n, text: text.to_owned() });
    }
    out
}

/// Each hunk's lines coloured for `lang` (a file's extension), plain text `fg`.
pub fn colour(hunks: &mut [Hunk], lang: &str, fg: [u8; 3]) {
    for hunk in hunks {
        let text: Vec<&str> = hunk.lines.iter().map(|l| l.text.as_str()).collect();
        let mut runs = highlight(lang, &text.join("\n"), fg);
        runs.resize_with(hunk.lines.len(), Vec::new);
        hunk.runs = runs;
    }
}

/// How many lines were added and removed in `hunks`.
pub fn counts(hunks: &[Hunk]) -> (usize, usize) {
    let n = |sign| hunks.iter().flat_map(|h| &h.lines).filter(|l| l.sign == sign).count();
    (n('+'), n('-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_becomes_numbered_hunks() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let new = "a\nb\nc\nD\ne\nf\ng\nh\n";
        let h = hunks(old, new, 1);
        assert_eq!(h.len(), 1);
        let signs: Vec<(char, Option<u32>, Option<u32>, &str)> = h[0].lines.iter().map(|l| (l.sign, l.old, l.new, l.text.as_str())).collect();
        assert_eq!(signs, [(' ', Some(3), Some(3), "c"), ('-', Some(4), None, "d"), ('+', None, Some(4), "D"), (' ', Some(5), Some(5), "e")]);
        assert_eq!(h[0].head, "@@ -3,3 +3,3 @@");
        assert_eq!(counts(&h), (1, 1));
    }

    #[test]
    fn a_last_line_without_its_newline_is_not_a_change() {
        let h = hunks("# readme", "# readme\nSecond line.", 3);
        let signs: Vec<(char, &str)> = h[0].lines.iter().map(|l| (l.sign, l.text.as_str())).collect();
        assert_eq!(signs, [(' ', "# readme"), ('+', "Second line.")]);
    }

    #[test]
    fn git_diff_text_is_read_back_with_its_numbers() {
        let text = "diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@ -10,3 +10,4 @@ fn x()\n keep\n-old\n+new\n+more\n tail\n\\ No newline at end of file\n";
        let h = parse_unified(text);
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].head, "@@ -10,3 +10,4 @@ fn x()");
        let numbers: Vec<(char, Option<u32>, Option<u32>)> = h[0].lines.iter().map(|l| (l.sign, l.old, l.new)).collect();
        assert_eq!(numbers, [(' ', Some(10), Some(10)), ('-', Some(11), None), ('+', None, Some(11)), ('+', None, Some(12)), (' ', Some(12), Some(13))]);
    }

    #[test]
    fn colouring_gives_every_line_its_runs() {
        let mut h = hunks("fn a() {}\n", "fn b() {}\nlet x = 1;\n", 3);
        colour(&mut h, "rs", [200, 200, 200]);
        assert_eq!(h[0].runs.len(), h[0].lines.len());
    }
}
