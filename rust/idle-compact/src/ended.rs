//! Tells whether a session id has been replaced: a live Claude process lists it among its former names.
use ctx_guard_common::bounded::{run_capture, DEFAULT_TIMEOUT};
use ctx_guard_common::{endedstore, home_path, now_secs, state_dir};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

const CLAUDE_COMMANDS: [&str; 2] = ["claude", "node"];
const START_MATCH_SECONDS: f64 = 120.0;

struct ProcessFacts {
    tty: String,
    started: f64,
    command: String,
}

fn sessions_dir() -> PathBuf {
    home_path(".claude/sessions")
}

fn read_session_file(path: &PathBuf) -> Option<Value> {
    let text = String::from_utf8(fs::read(path).ok()?).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value.is_object().then_some(value)
}

fn former_entries(data: &Value) -> Vec<&Value> {
    data.get("formerNames")
        .and_then(Value::as_array)
        .map(|entries| entries.iter().collect())
        .unwrap_or_default()
}

fn is_current(data: &Value, session_id: &str) -> bool {
    data.get("sessionId").and_then(Value::as_str) == Some(session_id)
}

fn is_former(data: &Value, session_id: &str) -> bool {
    former_entries(data)
        .iter()
        .any(|entry| entry.get("sessionId").and_then(Value::as_str) == Some(session_id))
}

fn mentions(data: &Value, session_id: &str) -> bool {
    is_current(data, session_id) || is_former(data, session_id)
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
    let mut rest = output.trim_start();
    let mut fields = Vec::new();
    for _ in 0..2 {
        let end = rest.find(char::is_whitespace)?;
        fields.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
    if rest.is_empty() {
        return None;
    }
    Some(ProcessFacts {
        tty: fields[0].to_string(),
        started: now - elapsed_seconds(fields[1])?,
        command: rest.trim().rsplit('/').next().unwrap_or("").to_string(),
    })
}

fn process_facts(pid: i64) -> Option<ProcessFacts> {
    let output = run_capture(
        "ps",
        &["-o", "tty=,etime=,comm=", "-p", &pid.to_string()],
        DEFAULT_TIMEOUT,
    )?;
    parse_facts(&output, now_secs())
}

fn started_seconds(data: &Value) -> Option<f64> {
    let started = data.get("startedAt")?;
    if started.is_boolean() {
        return None;
    }
    started.as_f64().map(|ms| ms / 1000.0)
}

fn is_same_claude(facts: &ProcessFacts, started: f64) -> bool {
    CLAUDE_COMMANDS.contains(&facts.command.as_str())
        && (facts.started - started).abs() <= START_MATCH_SECONDS
        && facts.tty != "??"
        && facts.tty != "-"
}

fn live_tty(data: &Value) -> Option<String> {
    let pid = data
        .get("pid")
        .and_then(Value::as_i64)
        .filter(|pid| *pid > 1)?;
    let started = started_seconds(data)?;
    process_facts(pid)
        .filter(|facts| is_same_claude(facts, started))
        .map(|facts| facts.tty)
}

fn is_live_session(data: &Value) -> bool {
    live_tty(data).is_some()
}

fn json_paths() -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(sessions_dir()) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    paths
}

fn mentioning_files(session_id: &str) -> Vec<Value> {
    json_paths()
        .iter()
        .filter_map(read_session_file)
        .filter(|data| mentions(data, session_id))
        .collect()
}

fn live_files_mentioning(session_id: &str) -> Vec<Value> {
    mentioning_files(session_id)
        .into_iter()
        .filter(is_live_session)
        .collect()
}

/// The sorted `/dev/<tty>` of every live Claude process whose session file mentions this id.
pub fn session_terminals(session_id: &str) -> Vec<String> {
    let found: BTreeSet<String> = mentioning_files(session_id)
        .iter()
        .filter_map(live_tty)
        .map(|tty| format!("/dev/{tty}"))
        .collect();
    found.into_iter().collect()
}

fn remember(session_id: &str) {
    endedstore::update(&state_dir(), &[session_id.to_string()], &[], now_secs());
}

fn forget(session_id: &str) {
    endedstore::update(&state_dir(), &[], &[session_id.to_string()], now_secs());
}

fn saved_as_ended(session_id: &str) -> bool {
    endedstore::load(&state_dir(), now_secs()).contains_key(session_id)
}

fn judge(live: &[Value], session_id: &str) -> bool {
    if live.iter().any(|data| is_current(data, session_id)) {
        forget(session_id);
        return false;
    }
    if live.is_empty() {
        return saved_as_ended(session_id);
    }
    remember(session_id);
    true
}

/// True when a live Claude process lists this id among its former ones and none uses it now, or it was saved as ended. Fails open.
pub fn session_has_ended(session_id: Option<&str>) -> bool {
    match session_id {
        Some(id) if !id.is_empty() => judge(&live_files_mentioning(id), id),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_must_be_claude_on_a_tty_started_when_the_file_says() {
        let facts = parse_facts("ttys001 00:10 /usr/local/bin/claude\n", 1000.0).unwrap();
        assert!(is_same_claude(&facts, 990.0));
        assert!(!is_same_claude(&facts, 500.0));
        let detached = parse_facts("?? 00:10 claude", 1000.0).unwrap();
        assert!(!is_same_claude(&detached, 990.0));
    }

    #[test]
    fn short_ps_output_gives_no_facts() {
        assert!(parse_facts("1 ??", 0.0).is_none());
    }

    #[test]
    fn etime_forms_are_read() {
        assert_eq!(elapsed_seconds("1-00:00:10"), Some(86410.0));
        assert_eq!(elapsed_seconds("bad"), None);
    }
}
