//! The per-transcript scan state file, named by the MD5 of the transcript path.
use crate::pyfmt::dumps;
use ctx_guard_common::logfile::temp_path_for;
use ctx_guard_common::md5::md5_hex;
use ctx_guard_common::parse_lenient;
use serde_json::{json, Map, Value};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub type State = Map<String, Value>;

pub fn state_file(dir: &Path, transcript: &str) -> PathBuf {
    dir.join(md5_hex(transcript.as_bytes()))
}

pub fn fresh_state() -> State {
    let value =
        json!({"offset": 0, "size": 0, "compactions": 0, "warned_at": 0, "warning_cooldowns": {}});
    value.as_object().cloned().unwrap_or_default()
}

pub fn reset_state() -> State {
    let mut state = fresh_state();
    state.insert("growth_history".into(), json!([]));
    state
}

pub fn load_state(path: &Path) -> State {
    let parsed = fs::read_to_string(path)
        .ok()
        .and_then(|text| parse_lenient(&text));
    match parsed {
        Some(Value::Object(map)) => map,
        _ => fresh_state(),
    }
}

/// Writes through a temp name of this process's own, so two prompts at once never share one temp file.
pub fn save_state(path: &Path, state: &State) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = temp_path_for(path);
    let written = fs::write(&tmp, dumps(&Value::Object(state.clone())))
        .and_then(|_| ctx_guard_common::replace_file(&tmp, path));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

pub fn write_atomically(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    fs::write(&tmp, text)?;
    ctx_guard_common::replace_file(Path::new(&tmp), path)
}

pub fn number(state: &State, key: &str) -> f64 {
    state.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

pub fn whole(state: &State, key: &str) -> i64 {
    number(state, key) as i64
}

pub fn history(state: &State) -> Vec<Value> {
    match state.get("growth_history") {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

pub fn growth(state: &State) -> (f64, usize) {
    let samples = history(state);
    if samples.len() < 2 {
        return (0.0, samples.len());
    }
    let recent = &samples[samples.len().saturating_sub(5)..];
    let token = |entry: &Value| entry.get("tokens").and_then(Value::as_f64).unwrap_or(0.0);
    let diff = token(&recent[recent.len() - 1]) - token(&recent[0]);
    let turns = (recent.len() - 1).max(1) as f64;
    (round_one_decimal(diff / turns), samples.len())
}

fn round_one_decimal(value: f64) -> f64 {
    (value * 10.0).round_ties_even() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cp1252_state_file_starts_fresh() {
        let dir = std::env::temp_dir().join(format!("ctxwarn-cp1252-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        fs::write(&path, b"{\"growth_history\": [], \"note\": \"caf\xe9\"}").unwrap();
        assert_eq!(load_state(&path), fresh_state());
        let _ = fs::remove_dir_all(&dir);
    }

    fn with_tokens(values: &[i64]) -> State {
        let entries: Vec<Value> = values
            .iter()
            .map(|t| json!({"ts": 1.0, "tokens": t}))
            .collect();
        let mut state = fresh_state();
        state.insert("growth_history".into(), Value::Array(entries));
        state
    }

    #[test]
    fn one_sample_has_no_rate() {
        assert_eq!(growth(&with_tokens(&[100])), (0.0, 1));
    }

    #[test]
    fn rate_uses_last_five_samples() {
        assert_eq!(
            growth(&with_tokens(&[0, 100, 200, 300, 400, 1400])),
            (325.0, 6)
        );
    }

    #[test]
    fn quarter_rounds_to_even_like_python() {
        assert_eq!(growth(&with_tokens(&[0, 1, 1, 1, 1])), (0.2, 5));
    }
}
