//! session-outcomes.jsonl: one record per session, replaced in place by later Stops.
use crate::payload;
use crate::record::{line_of, same_session, SOURCE};
use ctx_guard_common::filelock::locked;
use ctx_guard_common::logfile::{
    newest_lines, trim_if_large, write_replacing, KEEP_LOG_BYTES, MAX_LOG_BYTES,
};
use ctx_guard_common::pyjson::Value;
use ctx_guard_common::state_dir;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

fn outcomes_path() -> PathBuf {
    state_dir().join("session-outcomes.jsonl")
}

fn is_own_record(raw: &[u8], session_id: &Value) -> bool {
    let marker = SOURCE.as_bytes();
    if !raw.windows(marker.len()).any(|window| window == marker) {
        return false;
    }
    let Ok(text) = std::str::from_utf8(raw) else {
        return false;
    };
    let Some(record) = payload::parse_object(text) else {
        return false;
    };
    let from_us = matches!(record.get("source"), Some(Value::Str(source)) if source == SOURCE);
    from_us
        && record
            .get("session_id")
            .is_some_and(|id| same_session(id, session_id))
}

fn read_outcome_lines(path: &Path) -> Vec<Vec<u8>> {
    match fs::read(path) {
        Ok(data) => data
            .split(|byte| *byte == b'\n')
            .map(<[u8]>::to_vec)
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn has_own_record(lines: &[Vec<u8>], session_id: &Value) -> bool {
    lines.iter().any(|raw| is_own_record(raw, session_id))
}

/// The newest lines of `data` when it is over the shared log limit, so the file stays bounded.
fn within_size_limit(data: Vec<u8>) -> Vec<u8> {
    if data.len() as u64 <= MAX_LOG_BYTES {
        return data;
    }
    newest_lines(&data, KEEP_LOG_BYTES as usize).to_vec()
}

fn replace_own_record(path: &Path, lines: &[Vec<u8>], session_id: &Value, record: &Value) {
    let mut data: Vec<u8> = Vec::new();
    for raw in lines {
        if raw.is_empty() || is_own_record(raw, session_id) {
            continue;
        }
        data.extend_from_slice(raw);
        data.push(b'\n');
    }
    data.extend_from_slice(line_of(record).as_bytes());
    data.push(b'\n');
    write_replacing(path, &within_size_limit(data));
}

/// Appends without taking the outcomes lock; the caller already holds it.
fn append_outcome_held(path: &Path, line: &str) {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let _ = file.write_all(format!("{line}\n").as_bytes());
}

fn save_under_lock(path: &Path, session_id: &Value, record: &Value) -> bool {
    let lines = read_outcome_lines(path);
    if has_own_record(&lines, session_id) {
        replace_own_record(path, &lines, session_id, record);
        return false;
    }
    trim_if_large(path);
    append_outcome_held(path, &line_of(record));
    true
}

/// True when this call created the session's record, false when it replaced an earlier one.
pub fn save_snapshot(session_id: &Value, record: &Value) -> bool {
    let path = outcomes_path();
    locked(&path, || save_under_lock(&path, session_id, record))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> Value {
        Value::Str(text.to_string())
    }

    #[test]
    fn only_our_record_for_that_session_matches() {
        let mine = br#"{"source": "session-snapshot", "session_id": "a"}"#;
        let other_session = br#"{"source": "session-snapshot", "session_id": "b"}"#;
        let other_source = br#"{"source": "idle-compact", "session_id": "a"}"#;
        assert!(is_own_record(mine, &id("a")));
        assert!(!is_own_record(other_session, &id("a")));
        assert!(!is_own_record(other_source, &id("a")));
        assert!(!is_own_record(b"session-snapshot not json", &id("a")));
    }

    #[test]
    fn a_small_file_is_kept_whole() {
        assert_eq!(within_size_limit(b"a\nb\n".to_vec()), b"a\nb\n".to_vec());
    }

    #[test]
    fn an_oversized_file_keeps_its_newest_lines() {
        let line = format!("{}\n", "x".repeat(99));
        let data = line.repeat(11_000).into_bytes();
        let kept = within_size_limit(data);
        assert!(kept.len() as u64 <= KEEP_LOG_BYTES);
        assert!(kept.ends_with(b"\n"));
    }
}
