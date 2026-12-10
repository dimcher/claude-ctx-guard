//! Shared pieces for the compiled claude-ctx-guard hooks: state paths, the event log,
//! transcript tail reads. Each helper fails open, because a hook must never block Claude Code.
pub mod compact_points;
pub mod config;
pub mod crash;
pub mod pyjson;
mod fsutil;
pub use fsutil::{is_truthy, parse_lenient};
pub mod trim_check;

#[cfg(test)]
mod test_support;

use serde_json::{json, Map, Value};
use std::env;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn home() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub fn state_dir() -> PathBuf {
    home().join(".claude/context-guard")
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
    let dir = state_dir();
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let line = event_line(hook, kind, detail);
    let _ = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("log.jsonl"))
        .and_then(|mut f| f.write_all(format!("{}\n", line).as_bytes()));
}

/// The last `size` bytes of a file, decoded lossily like Python's `errors="ignore"`; empty on any error.
pub fn read_tail(path: &Path, size: u64) -> String {
    let Ok(mut file) = fs::File::open(path) else {
        return String::new();
    };
    let Ok(end) = file.seek(SeekFrom::End(0)) else {
        return String::new();
    };
    if file.seek(SeekFrom::Start(end.saturating_sub(size))).is_err() {
        return String::new();
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    decode_ignoring_errors(&bytes)
}

fn decode_ignoring_errors(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace('\u{FFFD}', "")
}

pub fn read_stdin_json() -> Option<Value> {
    let mut raw = String::new();
    std::io::stdin().read_to_string(&mut raw).ok()?;
    parse_lenient(&raw)
}

#[cfg(test)]
mod tests {
    use super::event_line;
    use serde_json::json;

    #[test]
    fn log_lines_are_laid_out_like_the_python_hooks() {
        let line = event_line("bash-budget", "trimmed", json!({"note": "caf\u{e9}", "chars": 12}));
        assert!(line.starts_with(r#"{"ts": "#), "{line}");
        let expected = format!(r#", "hook": "bash-budget", "event": "trimmed", "note": "caf{}e9", "chars": 12}}"#, r"\u00");
        assert!(line.ends_with(&expected), "{line}");
    }
}
