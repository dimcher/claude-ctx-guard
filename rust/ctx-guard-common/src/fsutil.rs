//! Small file helpers shared by the state-file modules: tolerant JSON reads and atomic JSON writes.
use serde_json::{Map, Value};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// `nt._getfinalpathname`: the path the system opens, with its `\\?\` prefix.
#[cfg(windows)]
pub fn final_path(path: &str) -> Result<String, Option<i32>> {
    fs::canonicalize(path)
        .map(|found| found.to_string_lossy().into_owned())
        .map_err(|error| error.raw_os_error())
}

/// `os.path.realpath(path)` (not strict) in Windows Python.
#[cfg(windows)]
pub fn win_realpath(path: &str) -> String {
    let cwd = std::env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    crate::ntpath::realpath(path, &cwd, &final_path)
}

/// `fs::canonicalize` spelled the way Python's `Path.resolve()` spells it: on Windows without
/// the `\\?\` prefix. Fails when the path does not exist.
pub fn canonical(path: &Path) -> io::Result<PathBuf> {
    let found = fs::canonicalize(path)?;
    Ok(python_spelling(path, found))
}

#[cfg(windows)]
fn python_spelling(path: &Path, _found: PathBuf) -> PathBuf {
    PathBuf::from(win_realpath(&path.to_string_lossy()))
}

#[cfg(not(windows))]
fn python_spelling(_path: &Path, found: PathBuf) -> PathBuf {
    found
}

pub(crate) fn read_json_object(path: &Path) -> Option<Map<String, Value>> {
    let text = crate::textmode::decode_locale(&fs::read(path).ok()?)?;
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
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    owner_only(&mut options);
    let mut file = options.open(path)?;
    file.write_all(text.as_bytes())
}

#[cfg(unix)]
fn owner_only(options: &mut fs::OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
}

#[cfg(not(unix))]
fn owner_only(_options: &mut fs::OpenOptions) {}

/// `ctx_guard_log.replace_file`: a rename over `target`.
#[cfg(unix)]
pub fn replace_file(source: &Path, target: &Path) -> io::Result<()> {
    fs::rename(source, target)
}

#[cfg(windows)]
const REPLACE_TRIES_WINDOWS: u32 = 5;

#[cfg(windows)]
fn is_permission_error(error: &io::Error) -> bool {
    error
        .raw_os_error()
        .is_some_and(crate::winerror::is_permission_error)
}

/// `ctx_guard_log.replace_file` on Windows: the rename is tried a few times, because it fails
/// with a `PermissionError` (access denied, sharing or lock violation) while another process has
/// `target` open. Rust renames with POSIX semantics where the file system allows it, so it can
/// succeed over a target held open with delete sharing, where `os.replace` would still fail.
#[cfg(windows)]
pub fn replace_file(source: &Path, target: &Path) -> io::Result<()> {
    let mut attempt = 1;
    loop {
        match fs::rename(source, target) {
            Err(error) if is_permission_error(&error) && attempt < REPLACE_TRIES_WINDOWS => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            result => return result,
        }
    }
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
