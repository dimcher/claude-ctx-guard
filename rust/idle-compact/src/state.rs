//! The per-session idle claims in `idle-compact.json`, guarded by `idle-compact.lock`.
use crate::pyfmt::{io_text, truthy, R};
use crate::settings::{
    claim_wait_seconds, longest_wait_seconds, session_wait_seconds, MAX_WAIT_MULTIPLIER,
};
use ctx_guard_common::pyjson::py_dumps;
use ctx_guard_common::{now_secs, parse_lenient, state_dir};
use serde_json::{json, Map, Value};
use std::fs::{self, OpenOptions};
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;

const STATE_KEEP_SECONDS: f64 = 24.0 * 3600.0;
const PENDING_GRACE_SECONDS: f64 = 120.0;
const RECENT_COMPACT_SECONDS: f64 = 3600.0;
pub const CONFIRM_KEY: &str = "_confirm";
const MISS_LIMIT: i64 = 3;
const STALE_MISS_SECONDS: f64 = 24.0 * 3600.0;
pub const SHADOW_STATUS: &str = "shadow";
const PAUSE_SECONDS: f64 = 24.0 * 3600.0;

pub type State = Map<String, Value>;

fn state_path() -> PathBuf {
    state_dir().join("idle-compact.json")
}

fn lock_path() -> PathBuf {
    state_dir().join("idle-compact.lock")
}

fn path_text(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

pub fn locked<T>(body: impl FnOnce() -> R<T>) -> R<T> {
    let dir = state_dir();
    fs::create_dir_all(&dir).map_err(|error| io_text(&error, &path_text(&dir)))?;
    let path = lock_path();
    let handle = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .map_err(|error| io_text(&error, &path_text(&path)))?;
    unsafe {
        libc::flock(handle.as_raw_fd(), libc::LOCK_EX);
    }
    let result = body();
    drop(handle);
    result
}

pub fn load_state() -> State {
    let Ok(text) = fs::read_to_string(state_path()) else {
        return State::new();
    };
    match parse_lenient(&text) {
        Some(Value::Object(state)) => state,
        _ => State::new(),
    }
}

pub fn save_state(state: &State) -> R<()> {
    let path = state_path();
    let temp = PathBuf::from(format!("{}.tmp", path_text(&path)));
    fs::write(&temp, py_dumps(&Value::Object(state.clone())))
        .map_err(|error| io_text(&error, &path_text(&temp)))?;
    fs::rename(&temp, &path).map_err(|error| io_text(&error, &path_text(&temp)))
}

fn entry_ts(value: &Value) -> Option<f64> {
    value.as_object()?.get("ts")?.as_f64()
}

pub fn fresh_entries(state: State) -> State {
    let cutoff = now_secs() - STATE_KEEP_SECONDS;
    state
        .into_iter()
        .filter(|(key, value)| key == CONFIRM_KEY || entry_ts(value).is_some_and(|ts| ts >= cutoff))
        .collect()
}

pub fn idle_entry(status: &str, mtime: f64, wait: Option<i64>) -> Value {
    let mut entry = json!({"status": status, "mtime": mtime, "ts": now_secs()});
    if let (Some(wait), Some(map)) = (wait, entry.as_object_mut()) {
        map.insert("wait".into(), json!(wait));
    }
    entry
}

fn entry_lifetime(entry: &Map<String, Value>) -> f64 {
    match entry.get("wait") {
        Some(wait) if truthy(wait) => wait.as_f64().unwrap_or(0.0),
        _ => longest_wait_seconds() as f64,
    }
}

pub fn already_handled(entry: Option<&Value>, mtime: f64) -> bool {
    let Some(entry) = entry.and_then(Value::as_object).filter(|e| !e.is_empty()) else {
        return false;
    };
    if entry.get("mtime").and_then(Value::as_f64) != Some(mtime) {
        return false;
    }
    if matches!(
        entry.get("status").and_then(Value::as_str),
        Some("done") | Some(SHADOW_STATUS)
    ) {
        return true;
    }
    let ts = entry.get("ts").and_then(Value::as_f64).unwrap_or(0.0);
    now_secs() - ts < entry_lifetime(entry) + PENDING_GRACE_SECONDS
}

/// The compacts sent to this session in the last hour, as a list of `{"ts": time}`.
fn recent_compacts(entry: Option<&Value>) -> Vec<Value> {
    let cutoff = now_secs() - RECENT_COMPACT_SECONDS;
    entry
        .and_then(|entry| entry.get("compacts"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|compact| {
            compact
                .get("ts")
                .and_then(Value::as_f64)
                .is_some_and(|ts| ts >= cutoff)
        })
        .cloned()
        .collect()
}

fn with_compacts(mut entry: Value, mut compacts: Vec<Value>, compacted: bool) -> Value {
    if compacted {
        compacts.push(json!({"ts": entry["ts"]}));
    }
    if !compacts.is_empty() {
        entry["compacts"] = Value::Array(compacts);
    }
    entry
}

fn record_idle(
    session_id: &str,
    status: &str,
    mtime: f64,
    wait: Option<i64>,
    compacted: bool,
) -> R<()> {
    let mut state = fresh_entries(load_state());
    let compacts = recent_compacts(state.get(session_id));
    let entry = with_compacts(idle_entry(status, mtime, wait), compacts, compacted);
    state.insert(session_id.to_string(), entry);
    save_state(&state)
}

pub fn claim_idle(session_id: &str, mtime: f64, path: &str) -> R<bool> {
    let wait = claim_wait_seconds(path)?;
    locked(|| {
        if already_handled(load_state().get(session_id), mtime) {
            return Ok(false);
        }
        record_idle(session_id, "pending", mtime, Some(wait), false)?;
        Ok(true)
    })
}

pub fn finish_idle(session_id: &str, mtime: f64, status: &str, compacted: bool) -> R<()> {
    locked(|| record_idle(session_id, status, mtime, None, compacted))
}

fn without_confirm(state: State) -> State {
    state
        .into_iter()
        .filter(|(key, _)| key != CONFIRM_KEY)
        .collect()
}

fn confirm_entry(state: &State) -> Map<String, Value> {
    state
        .get(CONFIRM_KEY)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn pause_value(entry: &Map<String, Value>) -> Option<f64> {
    entry
        .get("paused_until")
        .filter(|value| value.is_number())
        .and_then(Value::as_f64)
}

fn miss_count(entry: &Map<String, Value>, now: f64) -> i64 {
    let expired = pause_value(entry).is_some_and(|until| until <= now);
    match entry.get("misses").and_then(Value::as_i64) {
        Some(misses) if !expired && !miss_is_stale(entry, now) => misses.max(0),
        _ => 0,
    }
}

/// True when the last miss is more than a day old, so the count starts again.
fn miss_is_stale(entry: &Map<String, Value>, now: f64) -> bool {
    entry
        .get("ts")
        .filter(|value| value.is_number())
        .and_then(Value::as_f64)
        .is_some_and(|last| now - last > STALE_MISS_SECONDS)
}

/// The time the current pause ends, if one is running. An ended pause is cleared, which also resets the count.
pub fn active_pause() -> R<Option<f64>> {
    locked(|| {
        let state = fresh_entries(load_state());
        let Some(until) = pause_value(&confirm_entry(&state)) else {
            return Ok(None);
        };
        if until > now_secs() {
            return Ok(Some(until));
        }
        save_state(&without_confirm(state))?;
        Ok(None)
    })
}

/// `(until, started)`: keeps a pause already running, starts one when misses reach the limit.
fn pause_after(entry: &Map<String, Value>, misses: i64, now: f64) -> (Option<f64>, bool) {
    match pause_value(entry) {
        Some(running) if running > now => (Some(running), false),
        _ if misses >= MISS_LIMIT => (Some(now + PAUSE_SECONDS), true),
        _ => (None, false),
    }
}

fn miss_entry(misses: i64, now: f64, until: Option<f64>) -> Value {
    let mut entry = json!({"misses": misses, "ts": now});
    if let (Some(until), Some(map)) = (until, entry.as_object_mut()) {
        map.insert("paused_until".into(), json!(until));
    }
    entry
}

/// Counts one more missed compact. Returns the miss count and the pause end when this miss starts a pause.
pub fn register_miss() -> R<(i64, Option<f64>)> {
    locked(|| {
        let mut state = fresh_entries(load_state());
        let entry = confirm_entry(&state);
        let now = now_secs();
        let misses = miss_count(&entry, now) + 1;
        let (until, started) = pause_after(&entry, misses, now);
        state.insert(CONFIRM_KEY.to_string(), miss_entry(misses, now, until));
        save_state(&state)?;
        Ok((misses, if started { until } else { None }))
    })
}

pub fn reset_misses() -> R<()> {
    locked(|| save_state(&without_confirm(fresh_entries(load_state()))))
}

/// How many compacts this session got in the last hour. Other sessions and skipped attempts do not count.
fn recent_compact_count(state: &State, session_id: &str) -> i64 {
    recent_compacts(state.get(session_id)).len() as i64
}

/// Backs off after recent compacts of the same session; a wait chosen to land before the cache expires is not scaled.
pub fn scaled_wait_seconds(state: &State, path: Option<&str>, session_id: &str) -> R<i64> {
    let (seconds, follows_cache) = session_wait_seconds(path)?;
    if follows_cache {
        return Ok(seconds);
    }
    Ok(seconds * (1 + MAX_WAIT_MULTIPLIER.min(recent_compact_count(state, session_id))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_entry_carries_wait_only_when_given() {
        assert!(idle_entry("pending", 1.0, Some(900)).get("wait").is_some());
        assert!(idle_entry("done", 1.0, None).get("wait").is_none());
    }

    #[test]
    fn done_entry_with_same_mtime_is_handled() {
        let entry = idle_entry("done", 5.5, None);
        assert!(already_handled(Some(&entry), 5.5));
        assert!(!already_handled(Some(&entry), 6.0));
    }

    #[test]
    fn pending_entry_expires_after_its_wait_plus_grace() {
        let mut entry = idle_entry("pending", 5.5, Some(10));
        assert!(already_handled(Some(&entry), 5.5));
        entry["ts"] = json!(now_secs() - 200.0);
        assert!(!already_handled(Some(&entry), 5.5));
    }

    #[test]
    fn missing_or_empty_entry_is_not_handled() {
        assert!(!already_handled(None, 1.0));
        assert!(!already_handled(Some(&json!({})), 1.0));
    }

    #[test]
    fn fresh_entries_drops_old_and_malformed() {
        let mut state = State::new();
        state.insert("new".into(), idle_entry("done", 1.0, None));
        state.insert("old".into(), json!({"status": "done", "ts": 1.0}));
        state.insert("bad".into(), json!("text"));
        let kept = fresh_entries(state);
        assert_eq!(kept.keys().collect::<Vec<_>>(), vec!["new"]);
    }

    #[test]
    fn recent_compact_count_ignores_other_sessions_and_skipped_attempts() {
        let mut state = State::new();
        let compacted = with_compacts(idle_entry("done", 1.0, None), Vec::new(), true);
        state.insert("compacted".into(), compacted);
        state.insert("skipped".into(), idle_entry("done", 1.0, None));
        assert_eq!(recent_compact_count(&state, "compacted"), 1);
        assert_eq!(recent_compact_count(&state, "skipped"), 0);
        assert_eq!(recent_compact_count(&state, "unknown"), 0);
    }

    #[test]
    fn recent_compacts_drops_old_and_malformed() {
        let now = now_secs();
        let entry = json!({"compacts": [{"ts": now}, {"ts": now - 7200.0}, {"ts": "x"}, 5]});
        assert_eq!(recent_compacts(Some(&entry)), vec![json!({"ts": now})]);
        assert!(recent_compacts(Some(&json!({"compacts": "x"}))).is_empty());
    }

    #[test]
    fn third_miss_starts_a_pause_and_a_running_pause_is_kept() {
        let none = Map::new();
        assert_eq!(pause_after(&none, 2, 100.0), (None, false));
        assert_eq!(
            pause_after(&none, 3, 100.0),
            (Some(100.0 + PAUSE_SECONDS), true)
        );
        let running = json!({"paused_until": 500.0})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(pause_after(&running, 4, 100.0), (Some(500.0), false));
    }

    #[test]
    fn an_ended_pause_resets_the_miss_count() {
        let entry = json!({"misses": 3, "paused_until": 50.0})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(miss_count(&entry, 100.0), 0);
        assert_eq!(miss_count(&entry, 10.0), 3);
    }

    #[test]
    fn a_stale_miss_count_starts_again() {
        let old = json!({"misses": 2, "ts": 100.0})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(miss_count(&old, 100.0 + STALE_MISS_SECONDS + 1.0), 0);
        assert_eq!(miss_count(&old, 200.0), 2);
    }

    #[test]
    fn shadow_entries_stop_a_requeue() {
        let entry = idle_entry(SHADOW_STATUS, 5.5, None);
        assert!(already_handled(Some(&entry), 5.5));
        assert_eq!(
            recent_compact_count(&[("s".to_string(), entry)].into_iter().collect(), "s"),
            0
        );
    }

    #[test]
    fn the_confirm_entry_survives_the_daily_cleanup() {
        let mut state = State::new();
        state.insert(CONFIRM_KEY.into(), json!({"misses": 1, "ts": 1.0}));
        assert!(fresh_entries(state).contains_key(CONFIRM_KEY));
    }
}
