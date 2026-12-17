//! Which sessions Claude Code's live-session files say have ended, are busy, or are still open.
use ctx_guard_common::bounded::{run_capture_with_code, DEFAULT_TIMEOUT};
use ctx_guard_common::endedstore;
use ctx_guard_common::pyjson::{self, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const CACHE_SECONDS: f64 = 5.0;
const START_MATCH_SECONDS: f64 = 120.0;
const CLAUDE_COMMANDS: [&str; 2] = ["claude", "node"];
const WORKING_STATUSES: [&str; 2] = ["busy", "shell"];
const SHORT_ID_CHARS: usize = 12;

#[derive(Clone, Default)]
pub struct SessionState {
    pub ended: HashSet<String>,
    pub busy: HashSet<String>,
    pub idle: HashSet<String>,
    /// Short ids the session files not proven gone name, or None when closing cannot be trusted.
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

/// What ps said about a pid: its facts, that ps ran and found no such process, or nothing usable.
enum ProcessAnswer {
    Facts(ProcessFacts),
    Gone,
    Unknown,
}

#[derive(PartialEq)]
enum FileState {
    Live,
    Gone,
    Unknown,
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

/// Gone only for the "no such process" answer: exit code 1 and nothing printed.
fn answer_of(output: Option<(Option<i32>, String)>, now: f64) -> ProcessAnswer {
    match output {
        None => ProcessAnswer::Unknown,
        Some((Some(1), text)) if text.trim().is_empty() => ProcessAnswer::Gone,
        Some((_, text)) => {
            parse_facts(&text, now).map_or(ProcessAnswer::Unknown, ProcessAnswer::Facts)
        }
    }
}

fn process_facts(pid: i64) -> ProcessAnswer {
    let output = run_capture_with_code(
        "ps",
        &["-o", "etime=,comm=", "-p", &pid.to_string()],
        DEFAULT_TIMEOUT,
    );
    answer_of(output, ctx_guard_common::now_secs())
}

fn ps_works(facts_of: &dyn Fn(i64) -> ProcessAnswer) -> bool {
    matches!(
        facts_of(i64::from(std::process::id())),
        ProcessAnswer::Facts(_)
    )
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
    (facts.started - started).abs() <= START_MATCH_SECONDS
}

/// Gone only when ps worked and the pid is absent or began at another time; a matching start
/// with an unexpected command name proves nothing either way.
fn file_state(data: &Value, facts_of: &dyn Fn(i64) -> ProcessAnswer) -> FileState {
    let (Some(pid), Some(started)) = (int_field(data, "pid"), started_seconds(data)) else {
        return FileState::Unknown;
    };
    if pid <= 1 {
        return FileState::Unknown;
    }
    match facts_of(pid) {
        ProcessAnswer::Unknown => FileState::Unknown,
        ProcessAnswer::Gone => FileState::Gone,
        ProcessAnswer::Facts(facts) if !matches_start(&facts, started) => FileState::Gone,
        ProcessAnswer::Facts(facts) if CLAUDE_COMMANDS.contains(&facts.command.as_str()) => {
            FileState::Live
        }
        ProcessAnswer::Facts(_) => FileState::Unknown,
    }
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

fn ids_with_status(files: &[Value], statuses: &[&str]) -> HashSet<String> {
    files
        .iter()
        .filter(|data| {
            matches!(data.get("status"), Some(Value::Str(status)) if statuses.contains(&status.as_str()))
        })
        .filter_map(|data| id_of(data.get("sessionId")))
        .map(|sid| short(&sid))
        .collect()
}

fn working_ids(files: &[Value]) -> HashSet<String> {
    ids_with_status(files, &WORKING_STATUSES)
}

fn idle_ids(files: &[Value]) -> HashSet<String> {
    ids_with_status(files, &["idle"])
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

fn open_ids(kept: &[Value], trusted: bool) -> Option<HashSet<String>> {
    trusted.then(|| named_ids(kept))
}

fn with_state(
    files: &[Value],
    states: &[FileState],
    keep: impl Fn(&FileState) -> bool,
) -> Vec<Value> {
    files
        .iter()
        .zip(states)
        .filter(|(_, state)| keep(state))
        .map(|(data, _)| data.clone())
        .collect()
}

fn state_of(files: &[Value], states: &[FileState], trusted: bool, now: f64) -> SessionState {
    let live = with_state(files, states, |state| *state == FileState::Live);
    let kept = with_state(files, states, |state| *state != FileState::Gone);
    SessionState {
        ended: ended_ids(&live, now),
        busy: working_ids(&live),
        idle: idle_ids(&live),
        named: open_ids(&kept, trusted),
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

fn file_states(files: &[Value], facts_of: &dyn Fn(i64) -> ProcessAnswer) -> Vec<FileState> {
    files
        .iter()
        .map(|data| file_state(data, facts_of))
        .collect()
}

fn can_close(dir: &Path, complete: bool, facts_of: &dyn Fn(i64) -> ProcessAnswer) -> bool {
    complete && dir.is_dir() && ps_works(facts_of)
}

/// The ended, working, idle and named sessions, read at most every few seconds; a missing directory or bad file closes nothing.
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
    let states = file_states(&files, &process_facts);
    let trusted = can_close(&dir, complete, &process_facts);
    let state = state_of(&files, &states, trusted, now);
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
        assert!(working_ids(&files).contains("other1other1"));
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
    fn nothing_is_named_when_closing_is_not_trusted() {
        let files = [parse(r#"{"sessionId":"current-session-1"}"#)];
        assert!(open_ids(&files, false).is_none());
        assert!(open_ids(&[], true).is_some_and(|named| named.is_empty()));
    }

    #[test]
    fn gone_files_name_nothing_and_unknown_ones_keep_their_session() {
        let files = [
            parse(r#"{"sessionId":"gone-session-1","pid":7,"startedAt":1000000}"#),
            parse(r#"{"sessionId":"slow-session-1","pid":8,"startedAt":1000000}"#),
        ];
        let states = [FileState::Gone, FileState::Unknown];
        let state = state_of(&files, &states, true, 0.0);
        let named = state.named.unwrap();
        assert!(named.contains("slow-session") && !named.contains("gone-session"));
    }

    #[test]
    fn idle_and_shell_statuses_are_read() {
        let files = [
            parse(r#"{"sessionId":"idle-session-1","status":"idle"}"#),
            parse(r#"{"sessionId":"work-session-1","status":"shell"}"#),
        ];
        assert!(idle_ids(&files).contains("idle-session"));
        assert!(working_ids(&files).contains("work-session"));
    }

    #[test]
    fn an_empty_ps_answer_means_gone_and_a_failed_one_unknown() {
        let answer = |code, text: &str| answer_of(Some((code, text.to_string())), 0.0);
        assert!(matches!(answer(Some(1), ""), ProcessAnswer::Gone));
        assert!(matches!(answer(Some(2), ""), ProcessAnswer::Unknown));
        assert!(matches!(answer(None, ""), ProcessAnswer::Unknown));
        assert!(matches!(answer_of(None, 0.0), ProcessAnswer::Unknown));
        assert!(matches!(
            answer(Some(0), "soon claude"),
            ProcessAnswer::Unknown
        ));
    }

    #[cfg(unix)]
    #[test]
    fn ps_works_here() {
        assert!(ps_works(&process_facts));
    }

    #[test]
    fn working_ids_are_cut_to_twelve_characters() {
        let files = [parse(r#"{"sessionId":"abcdefghijklmnop","status":"busy"}"#)];
        assert!(working_ids(&files).contains("abcdefghijkl"));
    }

    #[test]
    fn bad_shapes_are_ignored() {
        let files = [parse(
            r#"{"sessionId":5,"formerNames":"x","status":"busy"}"#,
        )];
        assert!(detected_ended_ids(&files).is_empty() && working_ids(&files).is_empty());
    }

    #[test]
    fn etime_forms_are_read() {
        assert_eq!(elapsed_seconds("01:05"), Some(65.0));
        assert_eq!(elapsed_seconds("1-00:00:10"), Some(86410.0));
        assert_eq!(elapsed_seconds("x"), None);
    }

    #[test]
    fn a_process_must_be_claude_started_when_the_file_says() {
        let data = parse(r#"{"pid":7,"startedAt":990000}"#);
        let answer = |text: &'static str| move |_| answer_of(Some((Some(0), text.into())), 1000.0);
        assert!(file_state(&data, &answer(" 00:10 /usr/local/bin/claude\n")) == FileState::Live);
        assert!(file_state(&data, &answer("00:10 /bin/zsh")) == FileState::Unknown);
        assert!(file_state(&data, &answer("10:00 /usr/local/bin/claude")) == FileState::Gone);
    }

    #[test]
    fn a_dead_pid_is_gone_and_a_failed_check_unknown() {
        let data = parse(r#"{"pid":7,"startedAt":1000000}"#);
        assert!(file_state(&data, &|_| ProcessAnswer::Gone) == FileState::Gone);
        assert!(file_state(&data, &|_| ProcessAnswer::Unknown) == FileState::Unknown);
    }
}
