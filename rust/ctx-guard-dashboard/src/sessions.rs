//! Which sessions Claude Code's live-session files say have ended, are busy, or are still open.
use ctx_guard_common::bounded::{run_capture, DEFAULT_TIMEOUT};
use ctx_guard_common::endedstore;
use ctx_guard_common::pyjson::{self, Value};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

const CACHE_SECONDS: f64 = 5.0;
const START_MATCH_SECONDS: f64 = 120.0;
const CLAUDE_COMMANDS: [&str; 2] = ["claude", "node"];
const SHORT_ID_CHARS: usize = 12;

#[derive(Clone, Default)]
pub struct SessionState {
    pub ended: HashSet<String>,
    pub busy: HashSet<String>,
    /// Short ids any session file names, or None when no file proved its process alive.
    pub named: Option<HashSet<String>>,
}

struct Cached {
    key: Option<PathBuf>,
    at: f64,
    state: Option<SessionState>,
}

static CACHE: Mutex<Cached> = Mutex::new(Cached {
    key: None,
    at: 0.0,
    state: None,
});

struct ProcessFacts {
    started: f64,
    command: String,
}

fn sessions_dir() -> PathBuf {
    ctx_guard_common::home_path(".claude/sessions")
}

fn read_session_file(path: &PathBuf) -> Option<Value> {
    let text = fs::read(path).ok()?;
    let value = pyjson::parse(&String::from_utf8(text).ok()?).ok()?;
    matches!(value, Value::Dict(_)).then_some(value)
}

fn elapsed_seconds(etime: &str) -> Option<f64> {
    let (days, clock) = match etime.trim().rsplit_once('-') {
        Some((days, clock)) => (days.parse::<i64>().ok()?, clock),
        None => (0, etime.trim()),
    };
    let mut seconds = 0i64;
    for part in clock.split(':') {
        seconds = seconds * 60 + part.parse::<i64>().ok()?;
    }
    Some((seconds + days * 86400) as f64)
}

fn parse_facts(output: &str, now: f64) -> Option<ProcessFacts> {
    let text = output.trim_start();
    let split = text.find(char::is_whitespace)?;
    let (etime, command) = text.split_at(split);
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    Some(ProcessFacts {
        started: now - elapsed_seconds(etime)?,
        command: command.rsplit('/').next().unwrap_or("").to_string(),
    })
}

fn process_facts(pid: i64) -> Option<ProcessFacts> {
    let output = run_capture(
        "ps",
        &["-o", "etime=,comm=", "-p", &pid.to_string()],
        DEFAULT_TIMEOUT,
    )?;
    parse_facts(&output, ctx_guard_common::now_secs())
}

fn int_field(data: &Value, key: &str) -> Option<i64> {
    match data.get(key)? {
        Value::Int(text) => text.parse().ok(),
        _ => None,
    }
}

fn started_seconds(data: &Value) -> Option<f64> {
    match data.get("startedAt")? {
        Value::Int(text) => text.parse::<f64>().ok().map(|ms| ms / 1000.0),
        Value::Float(ms) => Some(ms / 1000.0),
        _ => None,
    }
}

fn matches_start(facts: &ProcessFacts, started: f64) -> bool {
    CLAUDE_COMMANDS.contains(&facts.command.as_str())
        && (facts.started - started).abs() <= START_MATCH_SECONDS
}

fn is_live_claude(data: &Value, facts_of: &dyn Fn(i64) -> Option<ProcessFacts>) -> bool {
    let (Some(pid), Some(started)) = (int_field(data, "pid"), started_seconds(data)) else {
        return false;
    };
    pid > 1 && facts_of(pid).is_some_and(|facts| matches_start(&facts, started))
}

fn id_of(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Str(text) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

fn short(id: &str) -> String {
    id.chars().take(SHORT_ID_CHARS).collect()
}

fn former_ids(data: &Value) -> Vec<String> {
    let Some(Value::List(entries)) = data.get("formerNames") else {
        return Vec::new();
    };
    entries
        .iter()
        .filter(|entry| matches!(entry, Value::Dict(_)))
        .filter_map(|entry| id_of(entry.get("sessionId")))
        .collect()
}

fn current_ids(files: &[Value]) -> HashSet<String> {
    files
        .iter()
        .filter_map(|data| id_of(data.get("sessionId")))
        .collect()
}

fn detected_ended_ids(files: &[Value]) -> Vec<String> {
    let current = current_ids(files);
    files
        .iter()
        .flat_map(former_ids)
        .filter(|sid| !current.contains(sid))
        .collect()
}

fn busy_ids(files: &[Value]) -> HashSet<String> {
    files
        .iter()
        .filter(|data| matches!(data.get("status"), Some(Value::Str(status)) if status == "busy"))
        .filter_map(|data| id_of(data.get("sessionId")))
        .map(|sid| short(&sid))
        .collect()
}

fn ended_ids(files: &[Value], now: f64) -> HashSet<String> {
    let current = current_ids(files);
    let forget: Vec<String> = current.iter().cloned().collect();
    let saved = endedstore::update(
        &ctx_guard_common::state_dir(),
        &detected_ended_ids(files),
        &forget,
        now,
    );
    saved
        .keys()
        .filter(|sid| !current.contains(*sid))
        .map(|sid| short(sid))
        .collect()
}

fn named_ids(files: &[Value]) -> HashSet<String> {
    let mut named = current_ids(files);
    named.extend(files.iter().flat_map(former_ids));
    named.iter().map(|sid| short(sid)).collect()
}

fn open_ids(files: &[Value], live: &[Value], complete: bool) -> Option<HashSet<String>> {
    (complete && !live.is_empty()).then(|| named_ids(files))
}

fn state_of(files: &[Value], complete: bool, live: &[Value], now: f64) -> SessionState {
    SessionState {
        ended: ended_ids(live, now),
        busy: busy_ids(live),
        named: open_ids(files, live, complete),
    }
}

fn json_paths(dir: &PathBuf) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    paths
}

/// The readable session files, and whether every file in the folder could be read.
fn session_files(dir: &PathBuf) -> (Vec<Value>, bool) {
    let paths = json_paths(dir);
    let files: Vec<Value> = paths.iter().filter_map(read_session_file).collect();
    let complete = files.len() == paths.len();
    (files, complete)
}

fn live_of(files: &[Value], facts_of: &dyn Fn(i64) -> Option<ProcessFacts>) -> Vec<Value> {
    files
        .iter()
        .filter(|data| is_live_claude(data, facts_of))
        .cloned()
        .collect()
}

/// The ended, busy and named sessions, read at most every few seconds; a missing directory or bad file changes nothing.
pub fn session_state(now: f64) -> SessionState {
    let dir = sessions_dir();
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let fresh =
        cache.key.as_ref() == Some(&dir) && (0.0..CACHE_SECONDS).contains(&(now - cache.at));
    if let (true, Some(state)) = (fresh, &cache.state) {
        return state.clone();
    }
    let (files, complete) = session_files(&dir);
    let state = state_of(&files, complete, &live_of(&files, &process_facts), now);
    *cache = Cached {
        key: Some(dir),
        at: now,
        state: Some(state.clone()),
    };
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Value {
        pyjson::parse(text).ok().unwrap()
    }

    #[test]
    fn a_former_id_of_a_live_file_is_ended_unless_it_is_current_elsewhere() {
        let files = [
            parse(
                r#"{"sessionId":"newnewnewnew1","formerNames":[{"sessionId":"oldoldoldold1"},{"sessionId":"other1other1x"}]}"#,
            ),
            parse(r#"{"sessionId":"other1other1x","status":"busy"}"#),
        ];
        assert_eq!(detected_ended_ids(&files), ["oldoldoldold1"]);
        assert!(busy_ids(&files).contains("other1other1"));
    }

    #[test]
    fn named_ids_cover_current_and_former_ids_of_every_file() {
        let files = [parse(
            r#"{"sessionId":"current-session-1","formerNames":[{"sessionId":"former-session-1"}]}"#,
        )];
        let named = named_ids(&files);
        assert!(named.contains("current-sess") && named.contains("former-sessi"));
    }

    #[test]
    fn nothing_is_named_without_a_live_file() {
        let files = [parse(r#"{"sessionId":"current-session-1"}"#)];
        assert!(open_ids(&files, &[], true).is_none());
        assert!(open_ids(&files, &files, false).is_none());
        assert!(open_ids(&files, &files, true).is_some());
    }

    #[test]
    fn busy_ids_are_cut_to_twelve_characters() {
        let files = [parse(r#"{"sessionId":"abcdefghijklmnop","status":"busy"}"#)];
        assert!(busy_ids(&files).contains("abcdefghijkl"));
    }

    #[test]
    fn bad_shapes_are_ignored() {
        let files = [parse(
            r#"{"sessionId":5,"formerNames":"x","status":"busy"}"#,
        )];
        assert!(detected_ended_ids(&files).is_empty() && busy_ids(&files).is_empty());
    }

    #[test]
    fn etime_forms_are_read() {
        assert_eq!(elapsed_seconds("01:05"), Some(65.0));
        assert_eq!(elapsed_seconds("1-00:00:10"), Some(86410.0));
        assert_eq!(elapsed_seconds("x"), None);
    }

    #[test]
    fn a_process_must_be_claude_started_when_the_file_says() {
        let facts = parse_facts(" 00:10 /usr/local/bin/claude\n", 1000.0).unwrap();
        assert!(matches_start(&facts, 990.0));
        assert!(!matches_start(&facts, 500.0));
        let other = parse_facts("00:10 /bin/zsh", 1000.0).unwrap();
        assert!(!matches_start(&other, 990.0));
    }

    #[test]
    fn a_dead_pid_is_not_live() {
        let data = parse(r#"{"pid":7,"startedAt":1000000}"#);
        assert!(!is_live_claude(&data, &|_| None));
    }
}
