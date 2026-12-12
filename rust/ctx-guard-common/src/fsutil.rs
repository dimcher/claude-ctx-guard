//! Small file helpers shared by the state-file modules: tolerant JSON reads and atomic JSON writes.
use serde_json::{Map, Value};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) fn read_json_object(path: &Path) -> Option<Map<String, Value>> {
    let text = fs::read_to_string(path).ok()?;
    match parse_lenient(&text)? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// Parses JSON that Python's `json` or JavaScript's `JSON.stringify` may write but serde_json
/// rejects (lone surrogate escapes, `NaN`), so a valid state file is never read as empty and
/// then overwritten. Lone surrogates become U+FFFD; `NaN` and `Infinity` become null.
pub fn parse_lenient(text: &str) -> Option<Value> {
    serde_json::from_str(text).ok().or_else(|| {
        crate::pyjson::parse(text)
            .ok()
            .map(|value| to_serde(&value))
    })
}

fn to_serde(value: &crate::pyjson::Value) -> Value {
    use crate::pyjson::Value as Py;
    match value {
        Py::Null => Value::Null,
        Py::Bool(flag) => Value::Bool(*flag),
        Py::Int(digits) => int_to_serde(digits),
        Py::Float(number) => {
            serde_json::Number::from_f64(*number).map_or(Value::Null, Value::Number)
        }
        Py::Str(text) => Value::String(text.clone()),
        Py::List(items) => Value::Array(items.iter().map(to_serde).collect()),
        Py::Dict(pairs) => Value::Object(
            pairs
                .iter()
                .map(|(k, v)| (k.clone(), to_serde(v)))
                .collect(),
        ),
    }
}

fn int_to_serde(digits: &str) -> Value {
    if let Ok(number) = digits.parse::<i64>() {
        return Value::from(number);
    }
    if let Ok(number) = digits.parse::<u64>() {
        return Value::from(number);
    }
    digits
        .parse::<f64>()
        .ok()
        .and_then(serde_json::Number::from_f64)
        .map_or(Value::Null, Value::Number)
}

fn temp_path(dir: &Path, prefix: &str) -> PathBuf {
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(
        "{}{}-{}-{}",
        prefix,
        std::process::id(),
        crate::now_millis(),
        n
    ))
}

fn write_new_file(path: &Path, text: &str) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(text.as_bytes())
}

/// Writes to a temp file in `dir`, then renames over `target`, so readers never see a partial file.
pub(crate) fn write_json_atomic(
    dir: &Path,
    prefix: &str,
    target: &Path,
    value: &Value,
) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let temp = temp_path(dir, prefix);
    let result = write_new_file(&temp, &crate::pyjson::py_dumps(value))
        .and_then(|_| fs::rename(&temp, target));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Python truthiness for a JSON value: null, false, 0, "", [] and {} are false.
pub fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lone_surrogate_escape_that_python_writes_is_read_as_replacement_char() {
        let value = parse_lenient(r#"{"probe": "a\ud83db"}"#).unwrap();
        assert_eq!(value["probe"], Value::String("a\u{FFFD}b".into()));
    }

    #[test]
    fn nan_and_infinity_become_null_instead_of_failing_the_whole_file() {
        let value = parse_lenient(r#"{"a": NaN, "b": Infinity, "c": 1}"#).unwrap();
        assert_eq!(value["a"], Value::Null);
        assert_eq!(value["b"], Value::Null);
        assert_eq!(value["c"], Value::from(1));
    }

    #[test]
    fn big_ints_past_u64_are_kept_as_numbers() {
        let value = parse_lenient(r#"{"n": 123456789012345678901234567890, "bad": [1,}"#);
        assert!(value.is_none());
        let value = parse_lenient(r#"{"n": 123456789012345678901234567890}"#).unwrap();
        assert!(value["n"].is_number());
    }

    #[test]
    fn plain_json_still_takes_the_serde_path() {
        assert_eq!(
            parse_lenient(r#"[1, "x", null]"#).unwrap(),
            serde_json::json!([1, "x", null])
        );
    }
}
