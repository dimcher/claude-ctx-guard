use ctx_guard_common::pyjson::Value;
use ctx_guard_common::pynum::{Crash, Num};
use ctx_guard_common::pyobj::strip;
use ctx_guard_common::pytext::{lines_with_ends, loads, read_text, translate_newlines, Text};
use std::path::Path;

const YEAR_3000: f64 = 32_503_680_000.0;

/// True for a dict whose ts is a real number at or after the cutoff. A bool, a string, null or
/// milliseconds never is.
pub fn in_window(record: &Value, cutoff: f64) -> bool {
    match record {
        Value::Dict(_) => match record.get("ts") {
            Some(ts @ (Value::Int(_) | Value::Float(_))) => Num::of(ts)
                .is_some_and(|ts| ts.ge(&Num::Float(cutoff)) && ts.lt(&Num::Float(YEAR_3000))),
            _ => false,
        },
        _ => false,
    }
}

/// False for a damaged line whose hook or result is a list or an object, which cannot be counted by name.
fn has_plain_names(record: &Value) -> bool {
    !["hook", "result"]
        .iter()
        .any(|name| matches!(record.get(name), Some(Value::List(_) | Value::Dict(_))))
}

/// The lines of a text file Python reads with `for line in open(path)`: none when `open`
/// fails, a crash when the bytes are not UTF-8.
fn file_lines(path: &Path) -> Result<Vec<String>, Crash> {
    match read_text(path) {
        Text::Read(text) => Ok(lines_with_ends(&text)),
        Text::Unreadable => Ok(Vec::new()),
        Text::NotUtf8 => Err(Crash),
    }
}

/// Log entries, stripped and non-blank, whose ts is inside the window.
pub fn log_entries(path: &Path, cutoff: f64) -> Result<Vec<Value>, Crash> {
    let mut entries = Vec::new();
    for line in file_lines(path)? {
        let line = strip(&line);
        if line.is_empty() {
            continue;
        }
        if let Some(entry) = loads(line)? {
            if in_window(&entry, cutoff) && has_plain_names(&entry) {
                entries.push(entry);
            }
        }
    }
    Ok(entries)
}

/// Session outcome records inside the window. These lines are parsed without `strip()`.
pub fn outcomes_in_window(path: &Path, cutoff: f64) -> Result<Vec<Value>, Crash> {
    let mut records = Vec::new();
    for line in file_lines(path)? {
        if let Some(record) = loads(&line)? {
            if in_window(&record, cutoff) {
                records.push(record);
            }
        }
    }
    Ok(records)
}

/// Every dict among the stripped, non-blank lines.
pub fn outcomes(path: &Path) -> Result<Vec<Value>, Crash> {
    let mut records = Vec::new();
    for line in file_lines(path)? {
        let line = strip(&line);
        if line.is_empty() {
            continue;
        }
        if let Some(record @ Value::Dict(_)) = loads(line)? {
            records.push(record);
        }
    }
    Ok(records)
}

/// The recorded content key, stripped; `None` when the file is missing or blank. Text that is
/// not UTF-8 raises, as only `OSError` is caught.
pub fn rust_key(path: &Path) -> Result<Option<String>, Crash> {
    match read_text(path) {
        Text::Read(text) => {
            let key = strip(&translate_newlines(&text)).to_string();
            Ok((!key.is_empty()).then_some(key))
        }
        Text::Unreadable => Ok(None),
        Text::NotUtf8 => Err(Crash),
    }
}

/// `load_settings(path).get("env")` as a dict; any `UnreadableSettings` reads as `{}`.
/// settings.json as a dict; empty when it is missing, unreadable or not an object.
pub fn settings(path: &Path) -> Result<Value, Crash> {
    if !path.exists() {
        return Ok(Value::Dict(Vec::new()));
    }
    let text = match read_text(path) {
        Text::Read(text) => text,
        Text::Unreadable | Text::NotUtf8 => return Ok(Value::Dict(Vec::new())),
    };
    match loads(&text)? {
        Some(settings @ Value::Dict(_)) => Ok(settings),
        _ => Ok(Value::Dict(Vec::new())),
    }
}

pub fn settings_env(settings: &Value) -> Vec<(String, Value)> {
    match settings.get("env") {
        Some(Value::Dict(env)) => env.clone(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(text: &str) -> Value {
        loads(text).unwrap().unwrap()
    }

    #[test]
    fn the_window_takes_real_number_timestamps_only() {
        assert!(in_window(&value(r#"{"ts": 10}"#), 5.0));
        assert!(in_window(&value(r#"{"ts": 5.0}"#), 5.0));
        assert!(!in_window(&value(r#"{"ts": 4}"#), 5.0));
        assert!(!in_window(&value(r#"{"ts": true}"#), 0.0));
        assert!(!in_window(&value(r#"{"ts": "9"}"#), 0.0));
        assert!(!in_window(&value(r#"{"ts": NaN}"#), 0.0));
        assert!(!in_window(&value("[1]"), 0.0));
    }
}
