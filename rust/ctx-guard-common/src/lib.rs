//! Shared pieces for the compiled claude-ctx-guard hooks: state paths, the event log,
//! transcript tail reads. Each helper fails open, because a hook must never block Claude Code.
pub mod bigint;
pub mod bounded;
pub mod compact_points;
pub mod config;
pub mod crash;
pub mod endedstore;
pub mod filelock;
mod fsutil;
pub mod hookenv;
pub mod logfile;
pub mod md5;
#[cfg(any(windows, test))]
pub mod ntpath;
pub mod pyerror;
pub mod pyint;
pub mod pyjson;
pub mod pyout;
pub use fsutil::{canonical, is_truthy, parse_lenient, replace_file};
pub mod pyfmt;
pub mod pykeys;
pub mod pynum;
pub mod pyobj;
pub mod pystdout;
pub mod pytext;
pub mod surrogates;
pub mod trim_check;
pub mod usage;
#[cfg(any(windows, test))]
pub mod winerror;

#[cfg(test)]
mod test_support;

use serde_json::{json, Map, Value};
use std::env;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The user's home like Python's `os.path.expanduser("~")`: `HOME`, else the account database,
/// else `/`. An empty `HOME` gives `/`, as Python's `"" + "/.claude"` does.
#[cfg(unix)]
pub fn home() -> PathBuf {
    match env::var_os("HOME") {
        Some(value) if value.is_empty() => PathBuf::from("/"),
        Some(value) => PathBuf::from(value),
        None => account_home().unwrap_or_else(|| PathBuf::from("/")),
    }
}

/// The user's home like Windows Python's `os.path.expanduser("~")`: `USERPROFILE`, else
/// `HOMEDRIVE` joined to `HOMEPATH`, else `~` itself. `HOME` is not read, as in Python 3.8 and later.
#[cfg(windows)]
pub fn home() -> PathBuf {
    if let Some(profile) = env::var_os("USERPROFILE") {
        return PathBuf::from(profile);
    }
    let Some(home_path) = env::var_os("HOMEPATH") else {
        return PathBuf::from("~");
    };
    let mut joined = env::var_os("HOMEDRIVE")
        .map(PathBuf::from)
        .unwrap_or_default();
    joined.push(home_path);
    joined
}

/// `os.path.expanduser("~/" + rel)`: the home with `rel` added the way Python adds it.
#[cfg(unix)]
pub fn home_path(rel: &str) -> PathBuf {
    home().join(rel)
}

/// `os.path.expanduser("~/" + rel)` on Windows, where Python keeps the `/` after the home.
#[cfg(windows)]
pub fn home_path(rel: &str) -> PathBuf {
    let mut text = home().into_os_string();
    text.push("/");
    text.push(rel);
    PathBuf::from(text)
}

#[cfg(unix)]
fn account_home() -> Option<PathBuf> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;
    unsafe {
        let entry = libc::getpwuid(libc::getuid());
        if entry.is_null() || (*entry).pw_dir.is_null() {
            return None;
        }
        let dir = CStr::from_ptr((*entry).pw_dir).to_bytes();
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(dir)))
    }
}

pub fn state_dir() -> PathBuf {
    home_path(".claude/context-guard")
}

pub fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn event_line(hook: &str, kind: &str, detail: Value) -> String {
    let mut event = Map::new();
    event.insert("ts".into(), json!(now_secs()));
    event.insert("hook".into(), json!(hook));
    event.insert("event".into(), json!(kind));
    if let Value::Object(map) = detail {
        event.extend(map);
    }
    pyjson::py_dumps(&Value::Object(event))
}

/// Appends one JSON line to `~/.claude/context-guard/log.jsonl`, the same shape the Python hooks write.
pub fn log_event(hook: &str, kind: &str, detail: Value) {
    let _ = logfile::append_line(
        &state_dir().join("log.jsonl"),
        &event_line(hook, kind, detail),
    );
}

/// The last `size` bytes of a file, decoded lossily like Python's `errors="ignore"`; empty on any error.
pub fn read_tail(path: &Path, size: u64) -> String {
    let Ok(mut file) = fs::File::open(path) else {
        return String::new();
    };
    let Ok(end) = file.seek(SeekFrom::End(0)) else {
        return String::new();
    };
    if file
        .seek(SeekFrom::Start(end.saturating_sub(size)))
        .is_err()
    {
        return String::new();
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    decode_ignoring_errors(&bytes)
}

/// Decodes UTF-8 like Python's `errors="ignore"`: invalid bytes are dropped, a real U+FFFD stays.
pub fn decode_ignoring_errors(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                text.push_str(valid);
                break;
            }
            Err(error) => {
                let (valid, after) = rest.split_at(error.valid_up_to());
                text.push_str(&String::from_utf8_lossy(valid));
                rest = &after[error.error_len().unwrap_or(after.len())..];
            }
        }
    }
    text
}

pub fn read_stdin_json() -> Option<Value> {
    let mut raw = String::new();
    std::io::stdin().read_to_string(&mut raw).ok()?;
    parse_lenient(&raw)
}

#[cfg(test)]
mod tests {
    use super::{decode_ignoring_errors, event_line};
    use serde_json::json;

    #[test]
    fn a_real_replacement_character_survives_decoding() {
        assert_eq!(
            decode_ignoring_errors("a\u{FFFD}b".as_bytes()),
            "a\u{FFFD}b"
        );
    }

    #[test]
    fn invalid_bytes_are_dropped_like_python_errors_ignore() {
        assert_eq!(decode_ignoring_errors(b"ok\xffgo\x80od\xe2\x82"), "okgood");
    }

    #[test]
    fn a_real_replacement_character_next_to_invalid_bytes_keeps_only_the_real_one() {
        let mut bytes = b"x\xff".to_vec();
        bytes.extend("\u{FFFD}".as_bytes());
        bytes.extend(b"\xfey");
        assert_eq!(decode_ignoring_errors(&bytes), "x\u{FFFD}y");
    }

    #[test]
    fn log_lines_are_laid_out_like_the_python_hooks() {
        let line = event_line(
            "bash-budget",
            "trimmed",
            json!({"note": "caf\u{e9}", "chars": 12}),
        );
        assert!(line.starts_with(r#"{"ts": "#), "{line}");
        let expected = format!(
            r#", "hook": "bash-budget", "event": "trimmed", "note": "caf{}e9", "chars": 12}}"#,
            r"\u00"
        );
        assert!(line.ends_with(&expected), "{line}");
    }
}
