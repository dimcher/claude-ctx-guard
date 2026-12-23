//! Reads only the transcript bytes added since the last prompt and tracks context size and compactions.
use crate::settings::Budget;
use crate::state::{
    history, load_state, number, reset_state, save_state, state_file, whole, State,
};
use ctx_guard_common::{decode_ignoring_errors, now_secs, parse_lenient, usage};
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const COMPACTION_MARK: &str = "This session is being continued";
const GROWTH_HISTORY_MAX: usize = 20;

pub struct Scan {
    pub size: i64,
    pub compactions: i64,
}

enum Reading {
    Boundary,
    Summary,
    Usage(i64),
    Nothing,
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

fn is_compact_boundary(line: &str) -> bool {
    let Some(Value::Object(entry)) = parse_lenient(line) else {
        return false;
    };
    entry.get("type").and_then(Value::as_str) == Some("system")
        && entry.get("subtype").and_then(Value::as_str) == Some("compact_boundary")
}

fn has_summary_flag(line: &str) -> bool {
    let Some(Value::Object(entry)) = parse_lenient(line) else {
        return false;
    };
    entry
        .get("isCompactSummary")
        .map(is_truthy)
        .unwrap_or(false)
}

/// The text a user message opens with, or nothing for a tool result, which may only quote the mark.
fn message_text(entry: &Value) -> Option<&str> {
    let content = entry.get("message")?.get("content")?;
    match content {
        Value::Array(blocks) => blocks.first()?.get("text")?.as_str(),
        other => other.as_str(),
    }
}

fn is_continuation_message(line: &str) -> bool {
    parse_lenient(line).is_some_and(|entry| {
        entry.get("type").and_then(Value::as_str) == Some("user")
            && message_text(&entry)
                .is_some_and(|text| text.trim_start().starts_with(COMPACTION_MARK))
    })
}

fn is_compact_summary(line: &str) -> bool {
    has_summary_flag(line) || is_continuation_message(line)
}

/// Context size of a main-thread call, through the same rules as idle-compact.
fn usage_size(line: &str) -> Option<i64> {
    match parse_lenient(line)? {
        Value::Object(entry) => usage::usage_total(&entry),
        _ => None,
    }
}

fn read_line(line: &str) -> Reading {
    if is_compact_boundary(line) {
        return Reading::Boundary;
    }
    if is_compact_summary(line) {
        return Reading::Summary;
    }
    if line.contains("\"usage\"") {
        if let Some(size) = usage_size(line) {
            return Reading::Usage(size);
        }
    }
    Reading::Nothing
}

/// Splits on newline bytes only and holds back a trailing line that is still being written.
fn complete_lines(chunk: &[u8]) -> Vec<&[u8]> {
    match chunk.iter().rposition(|&b| b == b'\n') {
        Some(last) => chunk[..last].split(|&b| b == b'\n').collect(),
        None => Vec::new(),
    }
}

fn read_from(path: &str, offset: u64) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut chunk = Vec::new();
    file.read_to_end(&mut chunk).ok()?;
    Some(chunk)
}

fn file_size(path: &str) -> Option<u64> {
    fs::metadata(Path::new(path)).ok().map(|meta| meta.len())
}

fn grow_history(state: &mut State, size: i64) {
    let mut samples = history(state);
    samples.push(json!({"ts": now_secs(), "tokens": size}));
    let excess = samples.len().saturating_sub(GROWTH_HISTORY_MAX);
    samples.drain(..excess);
    state.insert("growth_history".into(), Value::Array(samples));
}

fn record_history(state: &mut State, saw_usage: bool, size: i64) {
    if saw_usage && size > 0 {
        grow_history(state, size);
    } else if !state
        .get("growth_history")
        .map(Value::is_array)
        .unwrap_or(false)
    {
        state.insert("growth_history".into(), json!([]));
    }
}

struct Tally {
    consumed: u64,
    compactions: i64,
    size: i64,
    saw_usage: bool,
    awaiting_summary: bool,
}

fn apply_reading(tally: &mut Tally, reading: Reading) {
    match reading {
        Reading::Boundary => {
            tally.compactions += 1;
            tally.size = 0;
            tally.awaiting_summary = true;
        }
        Reading::Summary => {
            if !tally.awaiting_summary {
                tally.compactions += 1;
            }
            tally.size = 0;
            tally.awaiting_summary = false;
        }
        Reading::Usage(size) => {
            tally.size = size;
            tally.saw_usage = true;
            tally.awaiting_summary = false;
        }
        Reading::Nothing => {}
    }
}

fn was_awaiting_summary(state: &State) -> bool {
    state
        .get("awaiting_summary")
        .map(is_truthy)
        .unwrap_or(false)
}

fn tally_lines(chunk: &[u8], start: Tally, budget: &Budget) -> Tally {
    let mut tally = start;
    for raw in complete_lines(chunk) {
        if budget.exhausted() {
            break;
        }
        tally.consumed += raw.len() as u64 + 1;
        apply_reading(&mut tally, read_line(&decode_ignoring_errors(raw)));
    }
    tally
}

fn state_for_scan(path: &Path, current_size: u64) -> State {
    let state = load_state(path);
    if (current_size as f64) < number(&state, "size") {
        return reset_state();
    }
    state
}

/// Err means the state file could not be saved, which stops the hook silently like the Python `OSError`.
pub fn scan_incremental(state_dir: &Path, transcript: &str, budget: &Budget) -> Result<Scan, ()> {
    let path = state_file(state_dir, transcript);
    let empty = Scan {
        size: 0,
        compactions: 0,
    };
    let Some(current_size) = file_size(transcript) else {
        return Ok(empty);
    };
    let mut state = state_for_scan(&path, current_size);
    let offset = whole(&state, "offset").max(0) as u64;
    let Some(chunk) = read_from(transcript, offset) else {
        return Ok(empty);
    };
    let start = Tally {
        consumed: 0,
        compactions: whole(&state, "compactions"),
        size: whole(&state, "tokens"),
        saw_usage: false,
        awaiting_summary: was_awaiting_summary(&state),
    };
    let tally = tally_lines(&chunk, start, budget);
    let end = (offset + tally.consumed) as i64;
    state.insert("tokens".into(), json!(tally.size));
    state.insert("offset".into(), json!(end));
    state.insert("size".into(), json!(end));
    state.insert("compactions".into(), json!(tally.compactions));
    state.insert("awaiting_summary".into(), json!(tally.awaiting_summary));
    record_history(&mut state, tally.saw_usage, tally.size);
    save_state(&path, &state).map_err(|_| ())?;
    Ok(Scan {
        size: tally.size,
        compactions: tally.compactions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_partial_line_is_held_back() {
        assert_eq!(complete_lines(b"a\nb\npart"), vec![&b"a"[..], &b"b"[..]]);
    }

    #[test]
    fn no_newline_means_no_complete_line() {
        assert!(complete_lines(b"partial").is_empty());
    }

    #[test]
    fn lone_newline_is_one_empty_line() {
        assert_eq!(complete_lines(b"\n"), vec![&b""[..]]);
    }

    #[test]
    fn usage_adds_input_cache_read_and_creation() {
        let line = r#"{"message":{"usage":{"input_tokens":1,"cache_read_input_tokens":20,"cache_creation_input_tokens":300}}}"#;
        assert_eq!(usage_size(line), Some(321));
    }

    #[test]
    fn empty_usage_is_ignored() {
        assert_eq!(usage_size(r#"{"message":{"usage":{}}}"#), None);
    }

    #[test]
    fn subagent_synthetic_and_zero_calls_do_not_count() {
        let usage = r#""usage":{"input_tokens":5}"#;
        assert_eq!(
            usage_size(&format!(r#"{{"isSidechain":true,"message":{{{usage}}}}}"#)),
            None
        );
        assert_eq!(
            usage_size(&format!(
                r#"{{"message":{{"model":"<synthetic>",{usage}}}}}"#
            )),
            None
        );
        assert_eq!(
            usage_size(r#"{"message":{"usage":{"input_tokens":0}}}"#),
            None
        );
    }

    #[test]
    fn a_line_that_is_not_an_object_is_skipped() {
        assert_eq!(usage_size("[1]"), None);
        assert_eq!(usage_size("null"), None);
    }

    #[test]
    fn compact_boundary_and_summary_are_recognised() {
        assert!(is_compact_boundary(
            r#"{"type":"system","subtype":"compact_boundary"}"#
        ));
        assert!(is_compact_summary(r#"{"isCompactSummary":true}"#));
        assert!(!is_compact_summary(r#"{"isCompactSummary":false}"#));
    }
}
