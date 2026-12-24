//! Which sessions Claude Code's live-session files say have ended, are busy, or are still open.
use ctx_guard_common::bounded::{run_capture_with_code, DEFAULT_TIMEOUT};
use ctx_guard_common::endedstore;
use ctx_guard_common::pyjson::{self, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, TryLockError};

const CACHE_SECONDS: f64 = 5.0;
const START_MATCH_SECONDS: f64 = 120.0;
const CLAUDE_COMMANDS: [&str; 2] = ["claude", "node"];
const WORKING_STATUSES: [&str; 2] = ["busy", "shell"];
const SHORT_ID_CHARS: usize = 12;
const PS_LINE_EDGE: [char; 5] = [' ', '\t', '\r', '\x0b', '\x0c'];
const PS_GAP: [char; 2] = [' ', '\t'];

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

static REFRESH: Mutex<()> = Mutex::new(());

struct ProcessFacts {
    started: f64,
    command: String,
}

type ProcessTable = HashMap<i64, ProcessFacts>;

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

fn digits(text: &str) -> Option<i64> {
    let all_digits = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    all_digits.then(|| text.parse().ok()).flatten()
}

fn elapsed_seconds(etime: &str) -> Option<f64> {
    let (days, clock) = match etime.rsplit_once('-') {
        Some((days, clock)) => (digits(days)?, clock),
        None => (0, etime),
    };
    let mut seconds = 0i64;
    for part in clock.split(':') {
        seconds = seconds.checked_mul(60)?.checked_add(digits(part)?)?;
    }
    Some(seconds.checked_add(days.checked_mul(86400)?)? as f64)
}

fn ps_fields(line: &str) -> Vec<&str> {
    let mut rest = line.trim_matches(PS_LINE_EDGE);
    let mut fields = Vec::new();
    while fields.len() < 2 {
        let Some(at) = rest.find(PS_GAP) else { break };
        fields.push(&rest[..at]);
        rest = rest[at..].trim_start_matches(PS_GAP);
    }
    fields.push(rest);
    fields
}

fn pid_field(field: &str) -> Option<i64> {
    digits(field)
}

fn process_entry(fields: &[&str], now: f64) -> Option<ProcessFacts> {
    let [_, etime, command] = fields else {
        return None;
    };
    Some(ProcessFacts {
        started: now - elapsed_seconds(etime)?,
        command: command.rsplit('/').next().unwrap_or("").to_string(),
    })
}

/// Facts by pid; a line that does not start with a pid (a header) is skipped, and a pid line
/// that cannot be read spoils the whole table, so its process is never taken for gone.
fn parse_table(output: &str, now: f64) -> Option<ProcessTable> {
    let mut table = ProcessTable::new();
    for line in output.split(['\n', '\r']) {
        let fields = ps_fields(line);
        let Some(pid) = pid_field(fields[0]) else {
            continue;
        };
        table.insert(pid, process_entry(&fields, now)?);
    }
    Some(table)
}

/// The table, unless ps failed, timed out or did not list this server's own process.
fn table_of(output: Option<(Option<i32>, String)>, own: i64, now: f64) -> Option<ProcessTable> {
    let (Some(0), text) = output? else {
        return None;
    };
    parse_table(&text, now).filter(|table| table.contains_key(&own))
}

/// Facts by pid from the PowerShell `pid elapsed_seconds name` lines; a line that cannot
/// be read spoils the whole table, so its process is never taken for gone. Names lose
/// `.exe` so `claude.exe` matches CLAUDE_COMMANDS like `claude` does.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_windows_table(output: &str, now: f64) -> Option<ProcessTable> {
    let mut table = ProcessTable::new();
    for line in output.split(['\n', '\r']) {
        let fields = ps_fields(line);
        let Some(pid) = pid_field(fields[0]) else {
            continue;
        };
        let [_, elapsed, name] = fields.as_slice() else {
            return None;
        };
        let elapsed: f64 = elapsed.parse().ok()?;
        if elapsed < 0.0 {
            return None;
        }
        let mut command = name.rsplit(['/', '\\']).next().unwrap_or("").to_lowercase();
        if command.ends_with(".exe") {
            command.truncate(command.len() - 4);
        }
        table.insert(
            pid,
            ProcessFacts {
                started: now - elapsed,
                command,
            },
        );
    }
    Some(table)
}

#[cfg(windows)]
fn process_table() -> Option<ProcessTable> {
    // Windows has no `ps` unless Git Bash is installed, and the autostart entry's
    // PATH may not include it. Win32_Process.CreationDate gives the start time directly.
    // The elapsed value is formatted with the invariant culture: on a decimal-comma
    // locale PowerShell would otherwise print "123,45" and the whole table would fail.
    let script = "Get-CimInstance Win32_Process | ForEach-Object { \
        try { $elapsed = ((Get-Date) - $_.CreationDate).TotalSeconds } catch { continue }; \
        if ($elapsed -ge 0) { \"$($_.ProcessId) $($elapsed.ToString('F3', [System.Globalization.CultureInfo]::InvariantCulture)) $($_.Name)\" } }";
    for program in ["powershell", "pwsh"] {
        let output = run_capture_with_code(
            program,
            &["-NoProfile", "-NonInteractive", "-Command", script],
            DEFAULT_TIMEOUT,
        );
        if let Some((Some(0), text)) = output {
            if let Some(table) = parse_windows_table(&text, ctx_guard_common::now_secs())
                .filter(|table| table.contains_key(&i64::from(std::process::id())))
            {
                return Some(table);
            }
        }
    }
    None
}

#[cfg(not(windows))]
fn process_table() -> Option<ProcessTable> {
    let output = run_capture_with_code("ps", &["-A", "-o", "pid=,etime=,comm="], DEFAULT_TIMEOUT);
    table_of(
        output,
        i64::from(std::process::id()),
        ctx_guard_common::now_secs(),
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
fn file_state(data: &Value, table: Option<&ProcessTable>) -> FileState {
    let (Some(table), Some(pid), Some(started)) =
        (table, int_field(data, "pid"), started_seconds(data))
    else {
        return FileState::Unknown;
    };
    if pid <= 1 {
        return FileState::Unknown;
    }
    match table.get(&pid) {
        Some(facts) if matches_start(facts, started) => {
            if CLAUDE_COMMANDS.contains(&facts.command.as_str()) {
                FileState::Live
            } else {
                FileState::Unknown
            }
        }
        _ => FileState::Gone,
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

fn file_states(files: &[Value], table: Option<&ProcessTable>) -> Vec<FileState> {
    files.iter().map(|data| file_state(data, table)).collect()
}

fn can_close(dir: &Path, complete: bool, table: Option<&ProcessTable>) -> bool {
    complete && dir.is_dir() && table.is_some()
}

fn lock_cache() -> MutexGuard<'static, Cached> {
    CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn fresh_state(dir: &Path, now: f64) -> Option<SessionState> {
    let cache = lock_cache();
    let fresh =
        cache.key.as_deref() == Some(dir) && (0.0..CACHE_SECONDS).contains(&(now - cache.at));
    fresh.then(|| cache.state.clone()).flatten()
}

fn stale_state(dir: &Path) -> Option<SessionState> {
    let cache = lock_cache();
    (cache.key.as_deref() == Some(dir))
        .then(|| cache.state.clone())
        .flatten()
}

/// The process table is taken after the files are read: one taken before would miss a session
/// that started in between and call it gone.
fn refresh(dir: PathBuf, now: f64) -> SessionState {
    let (files, complete) = session_files(&dir);
    let table = process_table();
    let states = file_states(&files, table.as_ref());
    let trusted = can_close(&dir, complete, table.as_ref());
    let state = state_of(&files, &states, trusted, now);
    *lock_cache() = Cached {
        key: Some(dir),
        at: now,
        state: Some(state.clone()),
    };
    state
}

/// The ended, working, idle and named sessions, read at most every few seconds; a missing directory or bad file closes nothing.
///
/// One thread refreshes at a time, and while it does, the others get the last value for the same
/// folder instead of waiting on its ps call.
pub fn session_state(now: f64) -> SessionState {
    let dir = sessions_dir();
    if let Some(state) = fresh_state(&dir, now) {
        return state;
    }
    let _refreshing = match REFRESH.try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(TryLockError::WouldBlock) => {
            if let Some(state) = stale_state(&dir) {
                return state;
            }
            REFRESH
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        }
    };
    if let Some(state) = fresh_state(&dir, now) {
        return state;
    }
    refresh(dir, now)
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

    fn table(text: &str) -> Option<ProcessTable> {
        table_of(Some((Some(0), text.to_string())), 9, 1000.0)
    }

    #[test]
    fn the_table_needs_a_clean_exit_and_this_server_in_it() {
        let own = "    9 00:10 /usr/bin/dash\n";
        assert!(table(own).is_some());
        assert!(table_of(Some((Some(1), own.into())), 9, 1000.0).is_none());
        assert!(table_of(Some((None, own.into())), 9, 1000.0).is_none());
        assert!(table_of(None, 9, 1000.0).is_none());
        assert!(table("    7 00:10 claude\n").is_none());
    }

    #[test]
    fn a_header_is_skipped_and_a_bad_pid_line_spoils_the_table() {
        let listed =
            table("PID ELAPSED COMMAND\n9 00:10 dash\r\n7 1-00:00:10 /a b/claude\n").unwrap();
        assert_eq!(listed[&7].command, "claude");
        assert_eq!(listed[&7].started, 1000.0 - 86410.0);
        assert!(table("9 00:10 dash\n7 soon claude\n").is_none());
        assert!(table("9 00:10 dash\n7 00:10\n").is_none());
        assert!(table("9 00:10 dash\n99999999999999999999 soon claude\n").is_some());
        assert!(table("9 00:10 dash\r7 00:10 x\r\n").unwrap()[&7].command == "x");
    }

    #[test]
    fn the_last_line_for_a_pid_wins() {
        let listed = table("9 00:10 dash\n7 00:10 zsh\n7\t00:20  claude\n").unwrap();
        assert_eq!(listed[&7].command, "claude");
    }

    #[test]
    fn windows_table_parses_powershell_lines() {
        let listed = parse_windows_table(
            "9 10.5 python.exe\n7 65.0 claude.exe\n8 5.0 node.exe",
            1000.0,
        )
        .unwrap();
        assert_eq!(listed[&7].command, "claude");
        assert_eq!(listed[&8].command, "node");
        assert_eq!(listed[&7].started, 935.0);
        assert!(parse_windows_table("7 soon claude.exe", 0.0).is_none());
        assert!(parse_windows_table("7 -1 claude.exe", 0.0).is_none());
        assert!(parse_windows_table("7 10.0", 0.0).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn ps_lists_this_process() {
        assert!(process_table().is_some());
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
        assert_eq!(elapsed_seconds("-01:05"), None);
        assert_eq!(elapsed_seconds("+5"), None);
    }

    #[test]
    fn a_process_must_be_claude_started_when_the_file_says() {
        let data = parse(r#"{"pid":7,"startedAt":990000}"#);
        let state =
            |line: &str| file_state(&data, table(&format!("9 00:10 dash\n{line}\n")).as_ref());
        assert!(state("7 00:10 /usr/local/bin/claude") == FileState::Live);
        assert!(state("7 00:10 /bin/zsh") == FileState::Unknown);
        assert!(state("7 10:00 /usr/local/bin/claude") == FileState::Gone);
    }

    #[test]
    fn an_absent_pid_is_gone_and_no_table_unknown() {
        let data = parse(r#"{"pid":7,"startedAt":1000000}"#);
        assert!(file_state(&data, table("9 00:10 dash\n").as_ref()) == FileState::Gone);
        assert!(file_state(&data, None) == FileState::Unknown);
    }
}
