//! Usage history: what each finished turn used (tokens by kind, its cost when Claude Code gives
//! one, the model, the agent's project and title), one JSON line per model in `usage.jsonl`
//! under loom's state folder (`usage-<suffix>.jsonl` for a test instance). Written by the audit
//! log's thread, never the core's, and rotated as that log is (one older file kept), so it
//! stays bounded. Never sent anywhere; `usage_history` totals it by day, project and model.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use jiff::tz::TimeZone;
use serde_json::{Value, json};

use crate::api::{Error, Principal};

static FILE: OnceLock<PathBuf> = OnceLock::new();

/// How many days `usage_history` goes back, today included.
pub const DAYS: i64 = 90;

/// A line's token counts, by name.
const KINDS: [&str; 4] = ["input", "output", "cache_read", "cache_write"];

/// Where this app id's history goes (call once, at start).
pub fn init(app_id: &str) {
    let name = crate::state::suffix(app_id).map_or("usage.jsonl".to_owned(), |s| format!("usage-{s}.jsonl"));
    let _ = FILE.set(crate::state::dir().join(name));
}

/// What a turn used, per model: Claude Code's running totals (`modelUsage`) after it, less
/// those before it. Totals that went down (a /clear starts them over) count from zero.
pub fn turn(before: &Value, after: &Value) -> Vec<Value> {
    const FIELDS: [(&str, &str); 4] = [("input", "inputTokens"), ("output", "outputTokens"), ("cache_read", "cacheReadInputTokens"), ("cache_write", "cacheCreationInputTokens")];
    let count = |v: &Value, field: &str| v[field].as_u64().unwrap_or(0);
    let Some(after) = after.as_object() else { return Vec::new() };
    after
        .iter()
        .filter_map(|(model, now)| {
            let was = if FIELDS.iter().any(|(_, f)| count(now, f) < count(&before[model], f)) { &Value::Null } else { &before[model] };
            let mut entry = json!({ "model": model });
            for (name, field) in FIELDS {
                entry[name] = json!(count(now, field).saturating_sub(count(was, field)));
            }
            if KINDS.iter().all(|k| entry[k] == 0) {
                return None;
            }
            entry["cost"] = now["costUSD"].as_f64().map_or(Value::Null, |c| json!((c - was["costUSD"].as_f64().unwrap_or(0.0)).max(0.0)));
            Some(entry)
        })
        .collect()
}

/// Writes what agent `title` in `project` used in a turn (`turn`'s entries), as of now.
pub fn record(project: &Path, title: &str, turn: &[Value]) {
    let Some(path) = FILE.get() else { return };
    let at = jiff::Timestamp::now().as_second();
    for entry in turn {
        let mut line = entry.clone();
        line["at"] = json!(at);
        line["project"] = json!(project.to_string_lossy());
        line["title"] = json!(title);
        crate::audit::append(path.clone(), line.to_string());
    }
}

/// The lines' totals for the `DAYS` days up to `today` (in `tz`), newest first, a day with
/// nothing used too: `{days: [{day, rows: [{project, model, turns, input, output, cache_read,
/// cache_write, cost}]}]}`, a row's cost null when none of its turns had one.
fn totals<'a>(lines: impl Iterator<Item = &'a str>, today: jiff::civil::Date, tz: &TimeZone) -> Value {
    let days: Vec<String> = (0..DAYS).filter_map(|n| today.checked_sub(jiff::Span::new().days(n)).ok()).map(|d| d.to_string()).collect();
    let mut groups: BTreeMap<(String, String, String), Value> = BTreeMap::new();
    for line in lines {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let Some(day) = v["at"].as_i64().and_then(|at| jiff::Timestamp::from_second(at).ok()).map(|t| t.to_zoned(tz.clone()).date().to_string()) else { continue };
        if !days.contains(&day) {
            continue;
        }
        let (project, model) = (v["project"].as_str().unwrap_or_default().to_owned(), v["model"].as_str().unwrap_or_default().to_owned());
        let row = groups.entry((day, project.clone(), model.clone())).or_insert_with(|| json!({ "project": project, "model": model, "turns": 0, "input": 0, "output": 0, "cache_read": 0, "cache_write": 0, "cost": null }));
        row["turns"] = json!(row["turns"].as_u64().unwrap_or(0) + 1);
        for kind in KINDS {
            row[kind] = json!(row[kind].as_u64().unwrap_or(0) + v[kind].as_u64().unwrap_or(0));
        }
        if let Some(cost) = v["cost"].as_f64() {
            row["cost"] = json!(row["cost"].as_f64().unwrap_or(0.0) + cost);
        }
    }
    let days: Vec<Value> = days.iter().map(|d| json!({ "day": d, "rows": groups.iter().filter(|((day, ..), _)| day == d).map(|(_, row)| row.clone()).collect::<Vec<_>>() })).collect();
    json!({ "days": days })
}

/// `usage_history` for loom's window and the CLI.
pub fn serve() {
    crate::api::hub().handle_later("usage_history", |who, _, reply| {
        if !matches!(who, Principal::Window | Principal::Cli) {
            return reply(Err(Error::Forbidden("usage history, but from loom's window or the CLI".into())));
        }
        // Both files (up to ~20 MB) are read off the core's thread: agents go on meanwhile.
        crate::rt::spawn_local(async move {
            let read = || {
                let text: String = FILE.get().map(|f| [f.with_extension("jsonl.1"), f.clone()].iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect()).unwrap_or_default();
                totals(text.lines(), jiff::Zoned::now().date(), &TimeZone::system())
            };
            reply(crate::rt::spawn_blocking(read).await.map_err(|_| Error::Failed("it stopped unexpectedly".into())));
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_is_the_running_totals_growth_and_a_reset_counts_from_zero() {
        let before = json!({ "opus": { "inputTokens": 10, "outputTokens": 5, "cacheReadInputTokens": 100, "cacheCreationInputTokens": 0, "costUSD": 0.5 }, "haiku": { "inputTokens": 3, "outputTokens": 1 } });
        let after = json!({ "opus": { "inputTokens": 15, "outputTokens": 9, "cacheReadInputTokens": 300, "cacheCreationInputTokens": 20, "costUSD": 0.75 }, "haiku": { "inputTokens": 3, "outputTokens": 1 } });
        assert_eq!(turn(&before, &after), vec![json!({ "model": "opus", "input": 5, "output": 4, "cache_read": 200, "cache_write": 20, "cost": 0.25 })]);
        // After a /clear the totals start over: what they say now is the turn's.
        let cleared = json!({ "opus": { "inputTokens": 2, "outputTokens": 1, "cacheReadInputTokens": 0, "cacheCreationInputTokens": 0 } });
        assert_eq!(turn(&after, &cleared), vec![json!({ "model": "opus", "input": 2, "output": 1, "cache_read": 0, "cache_write": 0, "cost": null })]);
        assert!(turn(&before, &Value::Null).is_empty());
    }

    #[test]
    fn totals_go_by_day_project_and_model_for_ninety_days() {
        let tz = TimeZone::UTC;
        let today: jiff::civil::Date = "2026-11-30".parse().unwrap();
        let at = |day: &str| format!("{day}T12:00:00Z").parse::<jiff::Timestamp>().unwrap().as_second();
        let line = |day: &str, project: &str, model: &str, cost: Value| json!({ "at": at(day), "project": project, "model": model, "title": "t", "input": 10, "output": 2, "cache_read": 5, "cache_write": 1, "cost": cost }).to_string();
        let lines = [
            line("2026-11-30", "/p/a", "opus", json!(0.5)),
            line("2026-11-30", "/p/a", "opus", Value::Null),
            line("2026-11-30", "/p/b", "haiku", Value::Null),
            line("2026-11-29", "/p/a", "opus", json!(1.0)),
            line("2026-11-01", "/p/a", "opus", json!(9.0)),
            line("2026-08-01", "/p/a", "opus", json!(7.0)),
            "not json".to_owned(),
        ];
        let result = totals(lines.iter().map(String::as_str), today, &tz);
        let days = result["days"].as_array().unwrap();
        assert_eq!(days.len(), 90);
        assert_eq!(days[0]["day"], "2026-11-30");
        assert_eq!(days[13]["day"], "2026-11-17");
        assert_eq!(days[89]["day"], "2026-09-02");
        let rows = days[0]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], json!({ "project": "/p/a", "model": "opus", "turns": 2, "input": 20, "output": 4, "cache_read": 10, "cache_write": 2, "cost": 0.5 }));
        assert_eq!(rows[1]["cost"], Value::Null);
        assert_eq!(days[1]["rows"][0]["cost"], 1.0);
        assert_eq!(days[29]["rows"][0]["cost"], 9.0);
        let empty = |d: &Value| d["rows"].as_array().unwrap().is_empty();
        assert!(days[2..29].iter().all(empty) && days[30..].iter().all(empty), "older than 90 days: left out");
    }

    #[test]
    fn only_people_read_the_history() {
        crate::rt::set_host(|_| {}, |_, _| {});
        serve();
        let hub = crate::api::hub();
        // (answered later: "still being done" here)
        assert!(matches!(hub.connect(Principal::Cli).command("u1", "usage_history", json!({})), Err(Error::Failed(_))));
        assert!(matches!(hub.connect(Principal::Agent("1".into())).command("u2", "usage_history", json!({})), Err(Error::Forbidden(_))));
    }
}
