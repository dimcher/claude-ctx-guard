//! Checks that Claude Code really uses the Bash output bash-budget hands back.
//!
//! Each trim is recorded as pending with the spill file name (only in the trimmed text) and a probe
//! slice of the hidden middle (only in the full text). A later call finds the result of that same
//! call (by tool_use_id) in the transcript tail and stores a verdict per Claude Code version in
//! `trim-check.json`. Other results may hold the same text for their own reasons, so they are ignored.
use crate::filelock::locked;
use crate::fsutil::{read_json_object, write_json_atomic};
use crate::{log_event, now_secs, read_tail, state_dir};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::OnceLock;

const HOOK: &str = "trim-check";
pub const VERIFIED_FROM: [u64; 3] = [2, 1, 339];
const VERSION_TAIL_BYTES: u64 = 65536;
const RESULT_TAIL_BYTES: u64 = 1048576;
const PENDING_MAX: usize = 5;
const PENDING_KEEP_SECONDS: f64 = 3600.0;
const PROBE_CHARS: usize = 64;
const PROBE_FRACTIONS: [f64; 5] = [0.5, 0.3, 0.7, 0.15, 0.85];

type State = Map<String, Value>;

fn state_path() -> PathBuf {
    state_dir().join("trim-check.json")
}

fn version_pattern() -> Option<&'static Regex> {
    static PATTERN: OnceLock<Option<Regex>> = OnceLock::new();
    PATTERN
        .get_or_init(|| Regex::new(r#""version"\s*:\s*"([0-9]+(?:\.[0-9]+)*)""#).ok())
        .as_ref()
}

pub fn parse_version(text: &str) -> Option<Vec<u64>> {
    text.split('.')
        .map(|part| part.parse::<u64>().ok())
        .collect()
}

fn transcript_version(transcript: &str) -> Option<String> {
    let tail = read_tail(std::path::Path::new(transcript), VERSION_TAIL_BYTES);
    let last = version_pattern()?.captures_iter(&tail).last()?;
    last.get(1).map(|m| m.as_str().to_string())
}

fn ensure_array(state: &mut State, key: &str) {
    if !state.get(key).is_some_and(Value::is_array) {
        state.insert(key.into(), json!([]));
    }
}

fn ensure_object(state: &mut State, key: &str) {
    if !state.get(key).is_some_and(Value::is_object) {
        state.insert(key.into(), json!({}));
    }
}

fn load_state() -> State {
    let mut state = read_json_object(&state_path()).unwrap_or_default();
    ensure_array(&mut state, "pending");
    ensure_object(&mut state, "verdicts");
    drop_untrusted_verdicts(&mut state);
    state
}

/// An "ignored" verdict from before results were matched by call id: it may be a false alarm.
fn is_untrusted(verdict: &Value) -> bool {
    verdict.get("honored") == Some(&Value::Bool(false))
        && verdict.get("by_call_id") != Some(&Value::Bool(true))
}

fn drop_untrusted_verdicts(state: &mut State) {
    if let Some(Value::Object(verdicts)) = state.get_mut("verdicts") {
        verdicts.retain(|_, verdict| !is_untrusted(verdict));
    }
}

fn save_state(state: &State) {
    let _ = write_json_atomic(
        &state_dir(),
        ".trim-check.",
        &state_path(),
        &Value::Object(state.clone()),
    );
}

fn take_pending(state: &mut State) -> Vec<Value> {
    match state.remove("pending") {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    }
}

fn take_verdicts(state: &mut State) -> Map<String, Value> {
    match state.remove("verdicts") {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

fn char_slice(chars: &[char], start: usize, len: usize) -> String {
    chars[start..start + len].iter().collect()
}

fn probe_at(chars: &[char], fraction: f64) -> String {
    let start = ((chars.len() - PROBE_CHARS) as f64 * fraction) as usize;
    char_slice(chars, start, PROBE_CHARS)
}

/// Slices by code point, like Python str indexing.
pub fn probe_from(hidden: &str, shown: &str) -> Option<String> {
    let chars: Vec<char> = hidden.chars().collect();
    if chars.len() < PROBE_CHARS {
        return None;
    }
    PROBE_FRACTIONS
        .iter()
        .map(|f| probe_at(&chars, *f))
        .find(|probe| !probe.trim().is_empty() && !shown.contains(probe.as_str()))
}

/// Windows paths may mix `\\` and `/`; the spill name is the part after either.
fn basename(path: &str) -> &str {
    let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    path.rsplit(separators).next().unwrap_or("")
}

fn new_entry(
    transcript: &str,
    call_id: &str,
    spill_path: &str,
    hidden: &str,
    shown: &str,
    version: &str,
) -> Value {
    json!({
        "transcript": transcript,
        "tool_use_id": call_id,
        "spill": basename(spill_path),
        "probe": probe_from(hidden, shown),
        "version": version,
        "ts": now_secs(),
    })
}

fn push_pending(pending: &mut Vec<Value>, entry: Value) {
    pending.push(entry);
    let excess = pending.len().saturating_sub(PENDING_MAX);
    pending.drain(..excess);
}

/// Remember one trim so a later call can see what reached the transcript.
pub fn record_trim(transcript: &str, call_id: &str, spill_path: &str, hidden: &str, shown: &str) {
    let Some(version) = transcript_version(transcript) else {
        return;
    };
    if transcript.is_empty() || call_id.is_empty() {
        return;
    }
    let entry = new_entry(transcript, call_id, spill_path, hidden, shown, &version);
    locked(&state_path(), || add_pending(entry));
}

fn add_pending(entry: Value) {
    let mut state = load_state();
    let mut pending = take_pending(&mut state);
    push_pending(&mut pending, entry);
    state.insert("pending".into(), Value::Array(pending));
    save_state(&state);
}

fn tool_result_lines(transcript: &str) -> Vec<String> {
    read_tail(std::path::Path::new(transcript), RESULT_TAIL_BYTES)
        .split('\n')
        .filter(|line| line.contains("\"tool_result\""))
        .map(str::to_string)
        .collect()
}

fn message_content(entry: &Value) -> Option<Vec<Value>> {
    let message = match entry.as_object()?.get("message") {
        None => return Some(Vec::new()),
        Some(Value::Object(map)) => map,
        Some(_) => return None,
    };
    match message.get("content") {
        Some(Value::Array(blocks)) => Some(blocks.clone()),
        _ => Some(Vec::new()),
    }
}

fn is_result_of(block: &Map<String, Value>, call_id: &str) -> bool {
    block.get("type").and_then(Value::as_str) == Some("tool_result")
        && block.get("tool_use_id").and_then(Value::as_str) == Some(call_id)
}

fn block_text(block: &Value, call_id: &str) -> Option<String> {
    let map = block.as_object().filter(|map| is_result_of(map, call_id))?;
    Some(map.get("content").unwrap_or(&Value::Null).to_string())
}

fn line_texts(line: &str, call_id: &str) -> Vec<String> {
    let Some(entry) = crate::fsutil::parse_lenient(line) else {
        return Vec::new();
    };
    message_content(&entry)
        .unwrap_or_default()
        .iter()
        .filter_map(|block| block_text(block, call_id))
        .collect()
}

fn result_texts<'a>(transcript: &str, call_id: &'a str) -> impl Iterator<Item = String> + 'a {
    tool_result_lines(transcript)
        .into_iter()
        .flat_map(move |line| line_texts(&line, call_id))
}

fn encoded_probe(probe: &str) -> String {
    let quoted = Value::String(probe.to_string()).to_string();
    quoted[1..quoted.len() - 1].to_string()
}

/// The id of the trimmed call. Entries written before ids were kept have none and cannot be judged.
fn call_id(entry: &Value) -> Option<&str> {
    entry
        .get("tool_use_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

fn verdict_for(entry: &Value, call_id: &str) -> Option<bool> {
    let spill = entry.get("spill")?.as_str()?;
    let transcript = entry
        .get("transcript")
        .and_then(Value::as_str)
        .unwrap_or("");
    let probe = entry
        .get("probe")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
        .map(encoded_probe);
    for text in result_texts(transcript, call_id) {
        if text.contains(spill) {
            return Some(true);
        }
        if probe.as_ref().is_some_and(|p| text.contains(p.as_str())) {
            return Some(false);
        }
    }
    None
}

fn is_stale(entry: &Value) -> bool {
    let ts = entry.get("ts").and_then(Value::as_f64).unwrap_or(0.0);
    now_secs() - ts > PENDING_KEEP_SECONDS
}

fn log_version(kind: &str, version: &str) {
    log_event(HOOK, kind, json!({ "version": version }));
}

fn previous_verdict(verdicts: &Map<String, Value>, version: &str) -> Option<bool> {
    verdicts.get(version)?.get("honored")?.as_bool()
}

fn store_verdict(verdicts: &mut Map<String, Value>, version: &str, honored: bool) {
    let previous = previous_verdict(verdicts, version);
    verdicts.insert(
        version.into(),
        json!({ "honored": honored, "by_call_id": true, "ts": now_secs() }),
    );
    if previous != Some(honored) {
        log_version(
            if honored {
                "trim_honored"
            } else {
                "trim_not_honored"
            },
            version,
        );
    }
}

fn settle(entry: &Value, verdicts: &mut Map<String, Value>) -> bool {
    let Some(version) = entry.get("version").and_then(Value::as_str) else {
        return true;
    };
    let Some(call_id) = call_id(entry) else {
        return true;
    };
    match verdict_for(entry, call_id) {
        Some(honored) => {
            store_verdict(verdicts, version, honored);
            true
        }
        None if is_stale(entry) => {
            log_version("trim_check_unresolved", version);
            true
        }
        None => false,
    }
}

/// Settle pending trims whose results are now in a transcript. Returns the verdicts.
pub fn check_pending() -> Map<String, Value> {
    let mut quick = load_state();
    if take_pending(&mut quick).is_empty() {
        return take_verdicts(&mut quick);
    }
    locked(&state_path(), settle_pending)
}

fn settle_pending() -> Map<String, Value> {
    let mut state = load_state();
    let pending = take_pending(&mut state);
    let mut verdicts = take_verdicts(&mut state);
    if pending.is_empty() {
        return verdicts;
    }
    let remaining: Vec<Value> = pending
        .into_iter()
        .filter(|entry| !settle(entry, &mut verdicts))
        .collect();
    state.insert("pending".into(), Value::Array(remaining));
    state.insert("verdicts".into(), Value::Object(verdicts.clone()));
    save_state(&state);
    verdicts
}

/// Whether the PreToolUse wrapper must stay on: unknown or old version, or trims seen ignored.
pub fn wrapper_needed(transcript: &str) -> bool {
    let Some(version) = transcript_version(transcript) else {
        return true;
    };
    let Some(parsed) = parse_version(&version) else {
        return true;
    };
    match previous_verdict(&check_pending(), &version) {
        Some(false) => true,
        Some(true) => false,
        None => parsed.as_slice() < VERIFIED_FROM.as_slice(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::with_home;
    use std::fs;
    use std::path::Path;

    #[test]
    fn state_with_a_lone_surrogate_written_by_python_keeps_its_verdicts() {
        with_home(|_| {
            crate::test_support::write_state_file(
                "trim-check.json",
                r#"{"pending": [{"probe": "x\ud83dy", "spill": "s", "version": "2.1.400", "ts": 1}], "verdicts": {"2.1.399": "honored"}}"#,
            );
            let state = load_state();
            assert_eq!(state["verdicts"]["2.1.399"], serde_json::json!("honored"));
        })
    }

    fn hidden_text() -> String {
        (0..300)
            .map(|i| char::from(b'a' + (i * 7 % 26) as u8))
            .collect::<String>()
            + &"é".repeat(40)
    }

    fn write_transcript(dir: &Path, version: &str, result_content: Option<&str>) -> String {
        let mut text = format!("{{\"version\":\"{}\"}}\n", version);
        if let Some(content) = result_content {
            let block =
                json!({"type": "tool_result", "tool_use_id": "toolu_1", "content": content});
            text += &json!({"message": {"content": [block]}}).to_string();
            text.push('\n');
        }
        let path = dir.join("t.jsonl");
        fs::write(&path, text).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn record_for(transcript: &str) -> String {
        let hidden = hidden_text();
        record_trim(
            transcript,
            "toolu_1",
            "/tmp/spill-123.txt",
            &hidden,
            "short shown text",
        );
        probe_from(&hidden, "short shown text").unwrap()
    }

    #[test]
    fn recording_waits_while_another_session_holds_the_state_lock() {
        with_home(|dir| {
            let transcript = write_transcript(dir, "2.1.400", None);
            let holder = std::thread::spawn(|| {
                locked(&state_path(), || {
                    std::thread::sleep(std::time::Duration::from_millis(400))
                })
            });
            std::thread::sleep(std::time::Duration::from_millis(100));
            let started = std::time::Instant::now();
            record_for(&transcript);
            assert!(started.elapsed() >= std::time::Duration::from_millis(200));
            holder.join().unwrap();
            assert_eq!(load_state()["pending"].as_array().map(Vec::len), Some(1));
        });
    }

    #[test]
    fn honored_trim_clears_the_wrapper() {
        with_home(|dir| {
            let first = write_transcript(dir, "2.1.400", None);
            record_for(&first);
            assert!(!wrapper_needed(&first));
            let seen = write_transcript(dir, "2.1.400", Some("output cut, full at spill-123.txt"));
            assert!(!wrapper_needed(&seen));
            assert!(!wrapper_needed(&first));
        });
    }

    #[test]
    fn ignored_trim_keeps_the_wrapper() {
        with_home(|dir| {
            let first = write_transcript(dir, "2.1.400", None);
            let probe = record_for(&first);
            let seen =
                write_transcript(dir, "2.1.400", Some(&format!("full output {} end", probe)));
            assert!(wrapper_needed(&seen));
            assert!(wrapper_needed(&first));
        });
    }

    #[test]
    fn the_same_text_in_another_result_is_not_a_verdict() {
        with_home(|dir| {
            let first = write_transcript(dir, "2.1.400", None);
            let probe = record_for(&first);
            let other = json!({"type": "tool_result", "tool_use_id": "toolu_0", "content": probe});
            let mut text = fs::read_to_string(&first).unwrap();
            text += &json!({"message": {"content": [other]}}).to_string();
            fs::write(&first, text + "\n").unwrap();
            assert!(!wrapper_needed(&first));
            assert_eq!(load_state()["pending"].as_array().map(Vec::len), Some(1));
        });
    }

    #[test]
    fn an_ignored_verdict_from_before_call_ids_is_dropped() {
        with_home(|dir| {
            crate::test_support::write_state_file(
                "trim-check.json",
                r#"{"pending": [], "verdicts": {"2.1.400": {"honored": false, "ts": 1}}}"#,
            );
            assert!(!wrapper_needed(&write_transcript(dir, "2.1.400", None)));
        });
    }

    #[test]
    fn unseen_old_version_needs_wrapper_new_one_does_not() {
        with_home(|dir| {
            assert!(wrapper_needed(&write_transcript(dir, "2.1.338", None)));
            assert!(!wrapper_needed(&write_transcript(dir, "2.1.339", None)));
            assert!(!wrapper_needed(&write_transcript(dir, "2.2", None)));
        });
    }

    #[test]
    fn no_version_or_missing_transcript_needs_wrapper() {
        with_home(|dir| {
            assert!(wrapper_needed(""));
            assert!(wrapper_needed(&dir.join("missing.jsonl").to_string_lossy()));
        });
    }

    #[test]
    fn pending_is_capped_and_state_survives_bad_json() {
        with_home(|dir| {
            let transcript = write_transcript(dir, "2.1.400", None);
            (0..7).for_each(|_| {
                record_for(&transcript);
            });
            let state = load_state();
            assert_eq!(state["pending"].as_array().map(Vec::len), Some(PENDING_MAX));
            crate::test_support::write_state_file("trim-check.json", "{broken");
            assert_eq!(load_state()["pending"], json!([]));
        });
    }

    #[test]
    fn probe_slices_by_code_point_and_skips_shown_text() {
        let hidden = "é".repeat(100);
        let probe = probe_from(&hidden, "").unwrap();
        assert_eq!(probe.chars().count(), PROBE_CHARS);
        assert_eq!(probe_from(&hidden, &hidden), None);
        assert_eq!(probe_from("short", ""), None);
        assert_eq!(probe_from(&" ".repeat(200), ""), None);
    }

    #[test]
    fn version_parsing_compares_like_tuples() {
        assert_eq!(parse_version("2.1.339"), Some(vec![2, 1, 339]));
        assert_eq!(parse_version("2.x"), None);
        assert!(parse_version("2.1").unwrap().as_slice() < VERIFIED_FROM.as_slice());
    }
}
