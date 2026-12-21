//! The idle_prompt decision: compact or not, plus the regret score and the daily auto-calibration.
use crate::ended::session_has_ended;
use crate::log::log;
use crate::lost::close_lost_outcomes;
use crate::outcome::{from_kwargs, outcomes_path, record_session_outcome, Outcome};
use crate::pyfmt::{io_text, round_to, truthy, type_name, R};
use crate::rules::{gain_too_small, scaled_min_gain};
use crate::settings::{self, effective_ceiling};
use crate::state::{
    active_pause, claim_idle, fresh_entries, idle_entry, load_state, locked, save_state,
};
use crate::transcript::{
    context_tokens, count_post_boundary_turns, latest_cache_ratio, session_base_tokens,
};
use crate::tty::find_terminal;
use crate::worker::{record_worker_outcome, spawn_worker};
use ctx_guard_common::config::Source;
use ctx_guard_common::{home, now_secs, parse_lenient, state_dir};
use serde_json::{json, Map, Value};
use std::env;
use std::fs;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

const REGRET_MIN_TURNS: i64 = 5;
const CALIBRATE_MIN_RECORDS: usize = 5;
const CALIBRATE_COOLDOWN_SECONDS: f64 = 86400.0;

type Payload = Map<String, Value>;

fn text_field(payload: &Payload, key: &str) -> R<Option<String>> {
    match payload.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(other) if !truthy(other) => Ok(None),
        Some(other) => Err(format!(
            "expected str, bytes or os.PathLike object, not {}",
            type_name(other)
        )),
    }
}

fn session_id_of(payload: &Payload) -> Option<String> {
    payload
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn gain_is_too_small(path: &str, tokens: i64, ceiling: Option<i64>) -> R<bool> {
    let base = session_base_tokens(path)?;
    let min_gain = scaled_min_gain(settings::min_gain(), base);
    if !gain_too_small(tokens, base, min_gain, ceiling) {
        return Ok(false);
    }
    log(
        json!({"result": "skipped-low-gain", "tokens": tokens, "base": base, "gain": tokens - base, "min_gain": min_gain}),
    );
    Ok(true)
}

fn needs_compact(path: Option<&str>, tokens: i64) -> R<bool> {
    let Some(path) = path else {
        return Ok(false);
    };
    let (threshold, _) = settings::threshold_with_source();
    let ceiling = effective_ceiling(threshold, settings::ceiling());
    // Fix #1 parity: Ceiling bypass runs FIRST as an absolute safety bound,
    // then threshold, then gain check, then cache ratio. This matches the
    // Python ordering so that gain_is_too_small cannot veto compaction when
    // tokens exceed the ceiling, and cache checks run after gain checks.
    if tokens >= ceiling {
        return Ok(true);
    }
    if tokens < threshold {
        return Ok(false);
    }
    if gain_is_too_small(path, tokens, Some(ceiling))? {
        return Ok(false);
    }
    let ratio = latest_cache_ratio(path)?;
    if ratio >= settings::cache_ratio_skip() {
        log(
            json!({"result": "skipped-cache", "tokens": tokens, "cache_ratio": round_to(ratio, 3)}),
        );
        return Ok(false);
    }
    Ok(true)
}

fn pre_compact_tokens(session_id: &str) -> Option<Value> {
    let text = fs::read_to_string(outcomes_path()).ok()?;
    let mut found = None;
    for line in text.lines() {
        let Some(record) = parse_lenient(line) else {
            continue;
        };
        let Some(record) = record.as_object() else {
            continue;
        };
        if is_sent_for(record, session_id) {
            found = record.get("tokens").cloned();
        }
    }
    found
}

fn is_sent_for(record: &Payload, session_id: &str) -> bool {
    let positive = record
        .get("tokens")
        .and_then(Value::as_f64)
        .is_some_and(|tokens| tokens > 0.0);
    record.get("decision").and_then(Value::as_str) == Some("sent")
        && positive
        && record.get("session_id").and_then(Value::as_str) == Some(session_id)
}

fn regret_score(current: i64, pre_tokens: f64, turns: i64) -> f64 {
    let window = turns.max(REGRET_MIN_TURNS);
    let raw = (current as f64 / pre_tokens) * (REGRET_MIN_TURNS as f64 / window as f64);
    raw.clamp(0.0, 1.0)
}

fn store_regret_turns(session_id: &str, turns: i64) -> R<()> {
    locked(|| {
        let mut state = fresh_entries(load_state());
        let mut entry = match state.get(session_id) {
            Some(Value::Object(existing)) if !existing.is_empty() => existing.clone(),
            _ => idle_entry("done", 0.0, None)
                .as_object()
                .cloned()
                .unwrap_or_default(),
        };
        entry.insert("regret_turns".into(), json!(turns));
        state.insert(session_id.to_string(), Value::Object(entry));
        save_state(&state)
    })
}

fn already_measured(session_id: &str, turns: i64) -> bool {
    let state = fresh_entries(load_state());
    let measured = state
        .get(session_id)
        .and_then(|e| e.get("regret_turns"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    turns <= measured
}

fn score_regret(path: &str, session_id: &str) -> R<()> {
    let (turns, boundary_found) = count_post_boundary_turns(path)?;
    if !boundary_found || turns < REGRET_MIN_TURNS || already_measured(session_id, turns) {
        return Ok(());
    }
    let pre_tokens = match pre_compact_tokens(session_id).and_then(|v| v.as_f64()) {
        Some(pre) if pre != 0.0 => pre,
        _ => return Ok(()),
    };
    let current = context_tokens(path)?;
    let regret = round_to(regret_score(current, pre_tokens, turns), 3);
    record_session_outcome(&Outcome {
        tokens: json!(current),
        compacted: json!(true),
        would_compact: Some(true),
        decision: Some("regret".into()),
        regret: Some(regret),
        session_id: Some(json!(session_id)),
        ..Outcome::default()
    });
    store_regret_turns(session_id, turns)?;
    log(
        json!({"event": "regret", "regret": regret, "pre_tokens": pre_tokens_json(pre_tokens), "post_tokens": current}),
    );
    Ok(())
}

fn pre_tokens_json(pre_tokens: f64) -> Value {
    if pre_tokens.fract() == 0.0 && pre_tokens.abs() < 9e15 {
        json!(pre_tokens as i64)
    } else {
        json!(pre_tokens)
    }
}

fn measure_regret(path: Option<&str>, session_id: Option<&str>) {
    if let (Some(path), Some(session_id)) = (path, session_id.filter(|id| !id.is_empty())) {
        let _ = score_regret(path, session_id);
    }
}

fn calibrate_script() -> std::path::PathBuf {
    home().join(".claude/scripts/hooks/calibrate-thresholds")
}

const CALIBRATE_ATTEMPT_NAME: &str = "calibrate-attempt";

fn calibrated_at() -> f64 {
    modified_at(&state_dir().join("calibrated_thresholds.json"))
}

fn attempted_at() -> f64 {
    modified_at(&state_dir().join(CALIBRATE_ATTEMPT_NAME))
}

/// Starts the daily cooldown even when calibrate-thresholds exits without writing, which it does on too little data.
fn stamp_calibrate_attempt() -> std::io::Result<()> {
    let path = state_dir().join(CALIBRATE_ATTEMPT_NAME);
    fs::create_dir_all(state_dir())?;
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.set_modified(std::time::SystemTime::now())
}

fn modified_at(path: &std::path::Path) -> f64 {
    let modified = fs::metadata(path).and_then(|meta| meta.modified());
    modified
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0.0, |d| d.as_secs_f64())
}

const SNAPSHOT_SOURCES: [&str; 2] = ["session-snapshot", "stop-hook"];

fn is_snapshot_record(record: &Value) -> Option<bool> {
    match record.get("source") {
        None => Some(false),
        Some(Value::Array(_) | Value::Object(_)) => None,
        Some(source) => Some(
            source
                .as_str()
                .is_some_and(|name| SNAPSHOT_SOURCES.contains(&name)),
        ),
    }
}

fn records_since(cal_at: f64) -> Option<usize> {
    let text = fs::read_to_string(outcomes_path()).ok()?;
    let mut recent = 0;
    for line in text
        .lines()
        .filter(|line| !crate::pyfmt::strip(line).is_empty())
    {
        let Some(record) = parse_lenient(line) else {
            continue;
        };
        let Some(object) = record.as_object() else {
            continue;
        };
        let ts = object.get("ts").map_or(Some(0.0), Value::as_f64)?;
        if ts > cal_at && !is_snapshot_record(&record)? {
            recent += 1;
        }
    }
    Some(recent)
}

fn auto_calibrate_off() -> bool {
    std::env::var("IDLE_COMPACT_AUTO_CALIBRATE")
        .is_ok_and(|v| crate::pyfmt::strip(&v).to_lowercase() == "off")
}

/// The interpreter install.sh or update.sh chose, recorded in the state dir. With no record, calibrate is
/// skipped: a bare `python3` from PATH may be a different interpreter than the one the hooks run on.
fn chosen_python() -> Option<std::path::PathBuf> {
    fs::read_to_string(state_dir().join("python"))
        .ok()
        .map(|text| std::path::PathBuf::from(text.trim()))
        .filter(|path| path.is_file())
}

fn is_executable_file(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

fn compiled_calibrate() -> Option<std::path::PathBuf> {
    if env::var("CTX_GUARD_COMPILED").is_ok_and(|value| value == "off") {
        return None;
    }
    Some(home().join(".claude/scripts/bin/calibrate-thresholds")).filter(|p| is_executable_file(p))
}

fn python_calibrate() -> std::io::Result<Command> {
    let python = chosen_python().ok_or(std::io::ErrorKind::NotFound)?;
    let mut command = Command::new(python);
    command.arg(calibrate_script());
    Ok(command)
}

fn calibrate_command() -> std::io::Result<Command> {
    match compiled_calibrate() {
        Some(binary) => Ok(Command::new(binary)),
        None => python_calibrate(),
    }
}

fn spawn_calibrate() -> std::io::Result<()> {
    let mut command = calibrate_command()?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    command.spawn().map(|_| ())
}

/// Runs calibrate-thresholds detached when enough new outcomes piled up, at most once a day counted from the last attempt.
fn maybe_auto_calibrate() {
    if auto_calibrate_off() {
        return;
    }
    let cal_at = calibrated_at();
    if now_secs() - cal_at.max(attempted_at()) < CALIBRATE_COOLDOWN_SECONDS {
        return;
    }
    let Some(recent) = records_since(cal_at).filter(|count| *count >= CALIBRATE_MIN_RECORDS) else {
        return;
    };
    if stamp_calibrate_attempt().is_err() {
        return;
    }
    if spawn_calibrate().is_ok() {
        log(json!({"event": "auto-calibrate", "new_records": recent}));
    }
}

fn transcript_mtime(path: &str) -> R<f64> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(path).map_err(|error| io_text(&error, path))?;
    Ok(meta.mtime() as f64 + meta.mtime_nsec() as f64 * 1e-9)
}

fn queue_compact(path: &str, session_id: &str, kwargs: &Map<String, Value>) -> R<()> {
    let mtime = transcript_mtime(path)?;
    let offset = crate::watch::file_size(path)?;
    let Some((tty, owner)) = find_terminal()? else {
        log(json!({"result": "no-tty"}));
        record_worker_outcome(path, Some(kwargs), false, "no-tty");
        return Ok(());
    };
    if !claim_idle(session_id, mtime, path)? {
        log(json!({"result": "already-handled"}));
        record_worker_outcome(path, Some(kwargs), false, "already-handled");
        return Ok(());
    }
    spawn_worker(session_id, path, mtime, &tty, kwargs, offset, owner)?;
    log(json!({"result": "queued", "tty": tty}));
    Ok(())
}

fn source_text(source: Source) -> &'static str {
    source.as_str()
}

fn outcome_kwargs(
    payload: &Payload,
    tokens: i64,
    threshold: i64,
    ceiling: i64,
    source: Source,
) -> Map<String, Value> {
    let mut kwargs = Map::new();
    kwargs.insert("threshold".into(), json!(threshold));
    kwargs.insert("ceiling".into(), json!(ceiling));
    kwargs.insert("threshold_source".into(), json!(source_text(source)));
    kwargs.insert(
        "cwd".into(),
        payload.get("cwd").cloned().unwrap_or(Value::Null),
    );
    kwargs.insert(
        "session_id".into(),
        payload.get("session_id").cloned().unwrap_or(Value::Null),
    );
    kwargs.insert("tokens".into(), json!(tokens));
    kwargs
}

fn queue_for_payload(payload: &Payload, path: &str, kwargs: &Map<String, Value>) -> R<()> {
    let session_id = match payload.get("session_id") {
        None => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => {
            return Err(format!(
                "expected str, bytes or os.PathLike object, not {}",
                type_name(other)
            ))
        }
    };
    queue_compact(path, &session_id, kwargs)
}

fn paused_after_misses(kwargs: &Map<String, Value>, tokens: i64) -> R<bool> {
    let Some(until) = active_pause()? else {
        return Ok(false);
    };
    log(json!({"result": "paused-after-misses", "until": until}));
    let mut outcome = from_kwargs(
        kwargs,
        json!(tokens),
        json!(false),
        Some("paused-after-misses"),
    );
    outcome.would_compact = Some(false);
    record_session_outcome(&outcome);
    Ok(true)
}

fn handle_needed(
    payload: &Payload,
    path: Option<&str>,
    tokens: i64,
    kwargs: &Map<String, Value>,
) -> R<()> {
    log(json!({"result": "needs-compact", "tokens": tokens}));
    if paused_after_misses(kwargs, tokens)? {
        return Ok(());
    }
    record_session_outcome(&from_kwargs(kwargs, json!(tokens), Value::Null, None));
    match path {
        Some(path) => queue_for_payload(payload, path, kwargs),
        None => Ok(()),
    }
}

fn handle_skipped(tokens: i64, kwargs: &Map<String, Value>) {
    log(json!({"result": "skipped", "tokens": tokens}));
    let mut outcome = from_kwargs(kwargs, json!(tokens), json!(false), None);
    outcome.would_compact = Some(false);
    record_session_outcome(&outcome);
    maybe_auto_calibrate();
}

pub fn run(payload: &Payload) -> R<()> {
    if payload.get("notification_type").and_then(Value::as_str) != Some("idle_prompt") {
        return Ok(());
    }
    close_lost_outcomes();
    let path = text_field(payload, "transcript_path")?;
    let tokens = match &path {
        Some(path) => context_tokens(path)?,
        None => 0,
    };
    measure_regret(path.as_deref(), session_id_of(payload).as_deref());
    let (threshold, source) = settings::threshold_with_source();
    let configured_ceiling = settings::ceiling();
    let ceiling = effective_ceiling(threshold, configured_ceiling);
    settings::log_unused_trigger(threshold, configured_ceiling, ceiling);
    let kwargs = outcome_kwargs(payload, tokens, threshold, ceiling, source);
    if needs_compact(path.as_deref(), tokens)?
        && !session_has_ended(session_id_of(payload).as_deref())
    {
        handle_needed(payload, path.as_deref(), tokens, &kwargs)
    } else {
        handle_skipped(tokens, &kwargs);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regret_is_normalized_by_turn_window_and_capped() {
        assert_eq!(regret_score(50000, 100000.0, 5), 0.5);
        assert_eq!(regret_score(50000, 100000.0, 10), 0.25);
        assert_eq!(regret_score(500000, 100000.0, 5), 1.0);
    }

    #[test]
    fn sent_record_must_match_session_and_have_tokens() {
        let record = json!({"decision": "sent", "tokens": 90000, "session_id": "s1"});
        let map = record.as_object().cloned().unwrap_or_default();
        assert!(is_sent_for(&map, "s1"));
        assert!(!is_sent_for(&map, "s2"));
    }

    #[test]
    fn text_field_treats_empty_as_missing_and_rejects_numbers() {
        let payload = json!({"a": "", "b": 5, "c": "x", "d": 0})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(text_field(&payload, "a").unwrap(), None);
        assert_eq!(text_field(&payload, "z").unwrap(), None);
        assert_eq!(text_field(&payload, "d").unwrap(), None);
        assert_eq!(text_field(&payload, "c").unwrap(), Some("x".to_string()));
        assert_eq!(
            text_field(&payload, "b").unwrap_err(),
            "expected str, bytes or os.PathLike object, not int"
        );
    }

    #[test]
    fn whole_numbers_keep_integer_form_in_the_log() {
        assert_eq!(pre_tokens_json(90000.0), json!(90000));
        assert_eq!(pre_tokens_json(1.5), json!(1.5));
    }

    #[test]
    fn only_an_executable_regular_file_counts_as_a_compiled_calibrator() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("idle-compact-exec-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("tool");
        fs::write(&file, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!is_executable_file(&file));
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(is_executable_file(&file));
        assert!(!is_executable_file(&dir));
        assert!(!is_executable_file(&dir.join("missing")));
        fs::remove_dir_all(&dir).unwrap();
    }
}
