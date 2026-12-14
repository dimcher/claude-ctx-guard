//! Learns where Claude Code compacts by itself, from the automatic compacts this machine has seen.
//!
//! Samples are kept per `CLAUDE_CODE_AUTO_COMPACT_WINDOW` value in `compact-points.json`, because
//! changing the window moves the trigger. `learned_trigger` returns a low percentile of the samples.
use crate::filelock::locked;
use crate::fsutil::{is_truthy, read_json_object, write_json_atomic};
use crate::{now_secs, read_tail, state_dir};
use serde_json::{json, Map, Value};
use std::env;
use std::path::{Path, PathBuf};

const TRANSCRIPT_TAIL_BYTES: u64 = 262144;
const KEEP_SAMPLES: usize = 20;
const MIN_SAMPLES: usize = 3;
const LOW_PERCENTILE: f64 = 0.1;
const MIN_PLAUSIBLE_TOKENS: i64 = 20000;

fn points_path() -> PathBuf {
    state_dir().join("compact-points.json")
}

/// The window setting the samples belong to; "default" when `CLAUDE_CODE_AUTO_COMPACT_WINDOW` is unset.
pub fn window_key() -> String {
    let raw = env::var("CLAUDE_CODE_AUTO_COMPACT_WINDOW").unwrap_or_default();
    let raw = raw.trim();
    if !raw.is_empty() && raw.chars().all(|c| c.is_ascii_digit()) {
        raw.to_string()
    } else {
        "default".to_string()
    }
}

pub fn load_points() -> Map<String, Value> {
    read_json_object(&points_path()).unwrap_or_default()
}

pub fn save_points(points: &Map<String, Value>) -> bool {
    write_json_atomic(
        &state_dir(),
        ".compact-points.",
        &points_path(),
        &Value::Object(points.clone()),
    )
    .is_ok()
}

fn boundary_tokens(entry: &Map<String, Value>) -> Option<i64> {
    let meta = entry
        .get("compactMetadata")
        .filter(|m| is_truthy(m))?
        .as_object()?;
    if meta.get("trigger").and_then(Value::as_str) != Some("auto") {
        return None;
    }
    meta.get("preTokens")?
        .as_i64()
        .filter(|t| *t >= MIN_PLAUSIBLE_TOKENS)
}

fn boundary_id(entry: &Map<String, Value>, tokens: i64) -> Value {
    match entry.get("uuid") {
        Some(uuid) if is_truthy(uuid) => uuid.clone(),
        _ => Value::String(tokens.to_string()),
    }
}

fn parse_boundary(line: &str) -> Option<(Value, i64)> {
    if !line.contains("\"compact_boundary\"") {
        return None;
    }
    let value: Value = crate::fsutil::parse_lenient(line)?;
    let entry = value.as_object()?;
    let tokens = boundary_tokens(entry)?;
    Some((boundary_id(entry, tokens), tokens))
}

/// (id, preTokens) of the newest automatic compact_boundary in the transcript tail.
fn last_auto_compact(transcript: &str) -> Option<(Value, i64)> {
    read_tail(Path::new(transcript), TRANSCRIPT_TAIL_BYTES)
        .split('\n')
        .filter_map(parse_boundary)
        .next_back()
}

fn samples_for(points: &Map<String, Value>, key: &str) -> Vec<Value> {
    match points.get(key) {
        Some(Value::Array(samples)) => samples.clone(),
        _ => Vec::new(),
    }
}

fn has_sample(samples: &[Value], id: &Value) -> bool {
    samples.iter().any(|s| s.get("id") == Some(id))
}

fn appended(mut samples: Vec<Value>, id: Value, tokens: i64) -> Vec<Value> {
    samples.push(json!({ "id": id, "tokens": tokens, "ts": now_secs() }));
    let excess = samples.len().saturating_sub(KEEP_SAMPLES);
    samples.drain(..excess);
    samples
}

/// Add the newest automatic compact to the samples for the current window. Returns the tokens if it was new.
pub fn record(transcript: &str) -> Option<i64> {
    if transcript.is_empty() || !Path::new(transcript).is_file() {
        return None;
    }
    let (id, tokens) = last_auto_compact(transcript)?;
    locked(&points_path(), || add_sample(id, tokens))
}

fn add_sample(id: Value, tokens: i64) -> Option<i64> {
    let mut points = load_points();
    let key = window_key();
    let samples = samples_for(&points, &key);
    if has_sample(&samples, &id) {
        return None;
    }
    points.insert(key, Value::Array(appended(samples, id, tokens)));
    save_points(&points).then_some(tokens)
}

pub fn low_percentile(values: &[i64]) -> Option<i64> {
    let mut ordered = values.to_vec();
    ordered.sort_unstable();
    let index = (LOW_PERCENTILE * (ordered.len().checked_sub(1)? as f64)) as usize;
    ordered.get(index).copied()
}

fn sample_tokens(samples: &[Value]) -> Vec<i64> {
    samples
        .iter()
        .filter_map(|s| s.get("tokens").and_then(Value::as_i64))
        .collect()
}

/// Low percentile of the recorded compact points for the current window, or `None` with too few samples.
pub fn learned_trigger() -> Option<i64> {
    let tokens = sample_tokens(&samples_for(&load_points(), &window_key()));
    if tokens.len() >= MIN_SAMPLES {
        low_percentile(&tokens)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::with_home;
    use std::fs;

    fn write_boundary(dir: &Path, uuid: &str, trigger: &str, tokens: i64) -> String {
        let line = json!({"type": "system", "subtype": "compact_boundary", "uuid": uuid,
            "compactMetadata": {"trigger": trigger, "preTokens": tokens}});
        let path = dir.join("t.jsonl");
        fs::write(&path, format!("{{\"x\":1}}\n{}\n", line)).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn recording_waits_while_another_session_holds_the_points_lock() {
        with_home(|dir| {
            let path = write_boundary(dir, "waits", "auto", 150000);
            let holder = std::thread::spawn(|| {
                locked(&points_path(), || {
                    std::thread::sleep(std::time::Duration::from_millis(400))
                })
            });
            std::thread::sleep(std::time::Duration::from_millis(100));
            let started = std::time::Instant::now();
            assert_eq!(record(&path), Some(150000));
            assert!(started.elapsed() >= std::time::Duration::from_millis(200));
            holder.join().unwrap();
        });
    }

    #[test]
    fn percentile_picks_low_index() {
        let values: Vec<i64> = (1..=11).rev().collect();
        assert_eq!(low_percentile(&values), Some(2));
        assert_eq!(low_percentile(&[5, 9, 7]), Some(5));
        assert_eq!(low_percentile(&[]), None);
    }

    #[test]
    fn learned_trigger_needs_three_samples() {
        with_home(|dir| {
            assert_eq!(learned_trigger(), None);
            for (i, tokens) in [150000, 140000, 160000].iter().enumerate() {
                assert_eq!(learned_trigger(), None);
                let path = write_boundary(dir, &format!("u{}", i), "auto", *tokens);
                assert_eq!(record(&path), Some(*tokens));
            }
            assert_eq!(learned_trigger(), Some(140000));
        });
    }

    #[test]
    fn duplicate_manual_and_small_compacts_are_ignored() {
        with_home(|dir| {
            let path = write_boundary(dir, "same", "auto", 150000);
            assert_eq!(record(&path), Some(150000));
            assert_eq!(record(&path), None);
            assert_eq!(record(&write_boundary(dir, "m", "manual", 150000)), None);
            assert_eq!(record(&write_boundary(dir, "s", "auto", 1000)), None);
            assert_eq!(record(""), None);
            assert_eq!(record("/no/such/file"), None);
        });
    }

    #[test]
    fn samples_are_kept_per_window_and_capped() {
        with_home(|dir| {
            for i in 0..25 {
                record(&write_boundary(dir, &format!("u{}", i), "auto", 100000 + i));
            }
            env::set_var("CLAUDE_CODE_AUTO_COMPACT_WINDOW", " 500000 ");
            assert_eq!(window_key(), "500000");
            assert_eq!(learned_trigger(), None);
            record(&write_boundary(dir, "w", "auto", 90000));
            env::remove_var("CLAUDE_CODE_AUTO_COMPACT_WINDOW");
            let points = load_points();
            assert_eq!(
                points["default"].as_array().map(Vec::len),
                Some(KEEP_SAMPLES)
            );
            assert_eq!(points["500000"].as_array().map(Vec::len), Some(1));
        });
    }

    #[test]
    fn bad_points_file_fails_open() {
        with_home(|dir| {
            crate::test_support::write_state_file("compact-points.json", "[1]");
            assert_eq!(learned_trigger(), None);
            assert_eq!(
                record(&write_boundary(dir, "a", "auto", 150000)),
                Some(150000)
            );
        });
    }

    #[test]
    fn window_key_rejects_non_digits() {
        with_home(|_| {
            env::set_var("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "12k");
            assert_eq!(window_key(), "default");
        });
    }
}
