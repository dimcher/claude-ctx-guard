//! Error counts per hook over the newest log lines, and the confidence score built from them.
//!
//! Python keys the counts by any hashable hook value; here a truthy hook that is not a string stops
//! the report.
use crate::pynum::{Num, Py, Stop};
use crate::textfile::{entry, last, lines, Text};
use ctx_guard_common::pyjson::Value;
use std::collections::BTreeMap;

const WINDOW_LINES: usize = 200;
const STALE_SECS: i128 = 300;

#[derive(Default)]
pub struct Counts {
    pub total: u64,
    pub errors: u64,
}

pub type Health = BTreeMap<String, Counts>;

pub fn hook_health(log: &Text) -> Py<Health> {
    let mut health = Health::new();
    if let Text::Read(text) = log {
        for line in last(&lines(text), WINDOW_LINES) {
            if let Some(found) = entry(line)? {
                count(&mut health, &found)?;
            }
        }
    }
    Ok(health)
}

fn count(health: &mut Health, found: &Value) -> Py<()> {
    let hook = match found.get("hook") {
        Some(Value::Str(name)) if !name.is_empty() => name.clone(),
        Some(other) if other.truthy() => return Err(Stop),
        _ => return Ok(()),
    };
    let counts = health.entry(hook).or_default();
    counts.total += 1;
    if matches!(found.get("result"), Some(Value::Str(result)) if result == "error") {
        counts.errors += 1;
    }
    Ok(())
}

fn error_rate(counts: &Counts) -> f64 {
    counts.errors as f64 / counts.total as f64
}

fn failing_often(counts: &Counts) -> bool {
    counts.total >= 5 && error_rate(counts) > 0.05
}

fn staleness_penalty(staleness: Option<Num>) -> i64 {
    match staleness {
        None => 30,
        Some(age) if age.above(STALE_SECS) => 20,
        Some(_) => 0,
    }
}

pub fn confidence_score(health: &Health, staleness: Option<Num>) -> i64 {
    let failing = health.values().filter(|c| failing_often(c)).count() as i64;
    (100 - 15 * failing - staleness_penalty(staleness)).clamp(0, 100)
}

pub fn error_percent(counts: &Counts) -> f64 {
    error_rate(counts) * 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn health(log: &str) -> Py<Health> {
        hook_health(&Text::Read(log.to_string()))
    }

    #[test]
    fn counts_errors_per_named_hook() {
        let read = health(
            "{\"hook\": \"a\", \"result\": \"error\"}\n{\"hook\": \"a\"}\nbad\n{\"hook\": \"\"}\n",
        )
        .unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!((read["a"].total, read["a"].errors), (2, 1));
    }

    #[test]
    fn only_the_newest_lines_count() {
        let mut log = "[1]\n".to_string();
        log.push_str(&"{\"hook\": \"a\"}\n".repeat(WINDOW_LINES));
        assert_eq!(health(&log).unwrap()["a"].total, WINDOW_LINES as u64);
    }

    #[test]
    fn a_non_object_line_is_skipped_but_an_odd_hook_stops() {
        assert!(health("[1]\nnull\n").unwrap().is_empty());
        assert!(health("{\"hook\": 5}\n").is_err());
        assert!(health("{\"hook\": 0}\n").is_ok());
    }

    #[test]
    fn confidence_drops_for_failing_hooks_and_old_signals() {
        let mut read = Health::new();
        read.insert(
            "a".into(),
            Counts {
                total: 5,
                errors: 1,
            },
        );
        assert_eq!(confidence_score(&read, Some(Num::Float(301.0))), 65);
        assert_eq!(confidence_score(&Health::new(), None), 70);
        assert_eq!(confidence_score(&Health::new(), Some(Num::Int(0))), 100);
    }
}
