//! The detached worker: waits out the idle period, then types `/compact` once if the screen is safe.
use crate::ended::session_has_ended;
use crate::log::{log, merged};
use crate::outcome::{from_kwargs, record_session_outcome, Outcome};
use crate::pyfmt::{io_text, py_float, py_int, repr_str, R};
use crate::screen::attempt_compact;
use crate::settings::log_cache_wait_candidate;
use crate::state::{
    active_pause, finish_idle, load_state, locked, register_miss, reset_misses,
    scaled_wait_seconds, SHADOW_STATUS,
};
use crate::transcript::{context_tokens, post_compact_tokens};
use crate::tty::session_left_terminal;
use crate::watch::{file_size, IdleWatch};
use ctx_guard_common::now_secs;
use serde_json::{json, Map, Value};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

const POLL_SECONDS: f64 = 10.0;
const CONFIRM_SECONDS: f64 = 300.0;

static OUTCOME_WRITTEN: AtomicBool = AtomicBool::new(false);
static COMPACT_SENT: AtomicBool = AtomicBool::new(false);

fn parse_outcome_kwargs(raw: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

fn start_offset(path: &str, offset: Option<u64>) -> R<u64> {
    match offset {
        Some(offset) => Ok(offset),
        None => file_size(path),
    }
}

fn pause(seconds: f64) {
    thread::sleep(Duration::from_secs_f64(seconds.clamp(0.0, POLL_SECONDS)));
}

fn wait_for_idle(watch: &mut IdleWatch, job: &Job) -> R<bool> {
    let wait = locked(|| scaled_wait_seconds(&load_state(), Some(watch.path()), job.session_id))?;
    log_cache_wait_candidate(Some(watch.path()), wait)?;
    let deadline = job.mtime + wait as f64;
    while now_secs() < deadline {
        pause(deadline - now_secs());
        if !watch.check()? {
            return Ok(false);
        }
    }
    Ok(watch.check()? && watch.settled()?)
}

fn decision_tokens(path: &str, kwargs: &Map<String, Value>) -> Value {
    match kwargs.get("tokens") {
        Some(Value::Number(number)) if number.as_f64().is_some_and(|n| n > 0.0) => {
            Value::Number(number.clone())
        }
        _ => json!(context_tokens(path).unwrap_or(0)),
    }
}

/// Appends the authoritative outcome; the decision-time token count is kept because the compact may already
/// have landed in the transcript by now. For confirmed compactions, also captures post-compact tokens.
pub fn record_worker_outcome(
    path: &str,
    kwargs: Option<&Map<String, Value>>,
    compacted: bool,
    decision: &str,
) {
    let Some(kwargs) = kwargs else {
        return;
    };
    let tokens = decision_tokens(path, kwargs);
    let mut outcome: Outcome = from_kwargs(kwargs, tokens, json!(compacted), Some(decision));
    if compacted && !path.is_empty() {
        if let Ok(post) = post_compact_tokens(path) {
            if post > 0 {
                outcome.post_tokens = Some(json!(post));
            }
        }
    }
    record_session_outcome(&outcome);
    OUTCOME_WRITTEN.store(true, Ordering::SeqCst);
}

/// Once `/compact` was typed the outcome is `compacted: true` with decision `worker-error-after-send`; before that it is
/// `compacted: false` with `worker-error`.
fn record_worker_error(args: &[String], kwargs: Option<&Map<String, Value>>) {
    if OUTCOME_WRITTEN.load(Ordering::SeqCst) {
        return;
    }
    let path = args.get(1).map(String::as_str).unwrap_or("");
    let sent = COMPACT_SENT.load(Ordering::SeqCst);
    let decision = if sent {
        "worker-error-after-send"
    } else {
        "worker-error"
    };
    record_worker_outcome(path, kwargs, sent, decision);
}

fn watch_details(watch: &IdleWatch) -> Map<String, Value> {
    watch.details()
}

fn result_fields(result: &str, tty: &str, session_id: &str, details: Value) -> Value {
    let base = json!({"result": result, "tty": tty, "session_id": session_id});
    merged(base, details.as_object().cloned().unwrap_or_default())
}

struct Job<'a> {
    session_id: &'a str,
    path: &'a str,
    mtime: f64,
    tty: &'a str,
    kwargs: Option<&'a Map<String, Value>>,
    offset: Option<u64>,
    owner: Option<i64>,
}

fn abandon_wait(job: &Job, watch: &IdleWatch) {
    let base = json!({"result": "activity-during-wait", "tty": job.tty});
    log(merged(base, watch_details(watch)));
    record_worker_outcome(job.path, job.kwargs, false, "activity-during-wait");
}

/// True when the terminal lost the session: its process left, or /clear or /resume put another session in its place.
fn session_is_gone(job: &Job) -> R<bool> {
    Ok(session_left_terminal(job.tty, job.owner)? || session_has_ended(Some(job.session_id)))
}

fn attempt_if_still_there(job: &Job) -> R<(String, Value)> {
    if session_is_gone(job)? {
        return Ok(("session-gone".to_string(), json!({"owner_pid": job.owner})));
    }
    if let Some(until) = active_pause()? {
        return Ok(("paused-after-misses".to_string(), json!({"until": until})));
    }
    attempt_compact(job.tty)
}

/// IDLE_COMPACT_CONFIRM_SECONDS, else CONFIRM_SECONDS.
pub fn confirm_seconds() -> f64 {
    let parsed = std::env::var("IDLE_COMPACT_CONFIRM_SECONDS")
        .ok()
        .and_then(|raw| py_float(&raw));
    parsed
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .unwrap_or(CONFIRM_SECONDS)
}

fn wait_for_compact_marker(watch: &mut IdleWatch, seconds: f64) -> R<bool> {
    let deadline = now_secs() + seconds;
    while !watch.saw_compact_marker()? {
        let remaining = deadline - now_secs();
        if remaining <= 0.0 {
            return Ok(false);
        }
        pause(remaining);
    }
    Ok(true)
}

fn record_confirmed(job: &Job) -> R<()> {
    reset_misses()?;
    let post_tokens = post_compact_tokens(job.path).unwrap_or(0);
    let pre_tokens = job
        .kwargs
        .as_ref()
        .and_then(|kw| kw.get("tokens"))
        .and_then(|v| v.as_f64())
        .map(|n| n as u64)
        .unwrap_or(0);
    let log_entry = json!({
        "result": "compact-confirmed",
        "tty": job.tty,
        "session_id": job.session_id,
        "pre_tokens": pre_tokens,
        "post_tokens": post_tokens
    });
    log(log_entry);
    let mut kwargs_with_post = job.kwargs.cloned().unwrap_or_default();
    kwargs_with_post.insert("post_tokens".into(), json!(post_tokens));
    record_worker_outcome(job.path, Some(&kwargs_with_post), true, "sent");
    Ok(())
}

fn record_unconfirmed(job: &Job) {
    log(
        json!({"result": "compact-unconfirmed", "tty": job.tty, "session_id": job.session_id, "reason": "session-gone"}),
    );
    record_worker_outcome(job.path, job.kwargs, false, "compact-unconfirmed");
}

fn record_missed(job: &Job) -> R<()> {
    let (misses, until) = register_miss()?;
    log(
        json!({"result": "compact-missed", "tty": job.tty, "session_id": job.session_id, "misses": misses}),
    );
    if let Some(until) = until {
        log(json!({"result": "paused", "until": until}));
    }
    record_worker_outcome(job.path, job.kwargs, false, "compact-missed");
    Ok(())
}

fn confirm_sent(job: &Job, watch: &mut IdleWatch) -> R<()> {
    if wait_for_compact_marker(watch, confirm_seconds())? {
        record_confirmed(job)
    } else if session_left_terminal(job.tty, job.owner)? {
        record_unconfirmed(job);
        Ok(())
    } else {
        record_missed(job)
    }
}

fn status_for(result: &str) -> &'static str {
    if result == "would-send" {
        SHADOW_STATUS
    } else {
        "done"
    }
}

fn finish_attempt(job: &Job, watch: &mut IdleWatch) -> R<()> {
    let (result, details) = attempt_if_still_there(job)?;
    COMPACT_SENT.store(result == "sent", Ordering::SeqCst);
    finish_idle(
        job.session_id,
        job.mtime,
        status_for(&result),
        result == "sent",
    )?;
    log(merged(
        result_fields(&result, job.tty, job.session_id, details),
        watch_details(watch),
    ));
    if result == "sent" {
        return confirm_sent(job, watch);
    }
    record_worker_outcome(job.path, job.kwargs, false, &result);
    Ok(())
}

fn compact_when_idle(job: &Job) -> R<()> {
    let mut watch = IdleWatch::new(job.path, start_offset(job.path, job.offset)?, job.mtime)?;
    if !wait_for_idle(&mut watch, job)? {
        abandon_wait(job, &watch);
        return Ok(());
    }
    finish_attempt(job, &mut watch)
}

fn parse_offset(raw: &str) -> R<u64> {
    let value = py_int(raw)
        .ok_or_else(|| format!("invalid literal for int() with base 10: {}", repr_str(raw)))?;
    u64::try_from(value).map_err(|_| "[Errno 22] Invalid argument".to_string())
}

fn parse_owner(raw: &str) -> R<i64> {
    py_int(raw).ok_or_else(|| format!("invalid literal for int() with base 10: {}", repr_str(raw)))
}

fn parse_mtime(raw: &str) -> R<f64> {
    py_float(raw).ok_or_else(|| format!("could not convert string to float: {}", repr_str(raw)))
}

fn required_args(args: &[String]) -> R<&[String]> {
    if args.len() < 4 {
        return Err(format!(
            "not enough values to unpack (expected 4, got {})",
            args.len()
        ));
    }
    Ok(args)
}

fn run_job(args: &[String], kwargs: Option<&Map<String, Value>>) -> R<()> {
    let args = required_args(args)?;
    let offset = args.get(5).map(|raw| parse_offset(raw)).transpose()?;
    let owner = args.get(6).map(|raw| parse_owner(raw)).transpose()?;
    let job = Job {
        session_id: &args[0],
        path: &args[1],
        mtime: parse_mtime(&args[2])?,
        tty: &args[3],
        kwargs,
        offset,
        owner,
    };
    compact_when_idle(&job)
}

/// `args` are the values after `--worker`: session id, transcript path, mtime, tty, outcome JSON, offset, owner pid.
/// On any error the pending outcome is closed as `worker-error` (unless one was already written) and the error is returned for the log.
pub fn run_worker(args: &[String]) -> R<()> {
    let kwargs = args.get(4).and_then(|raw| parse_outcome_kwargs(raw));
    let result = run_job(args, kwargs.as_ref());
    if result.is_err() {
        record_worker_error(args, kwargs.as_ref());
    }
    result
}

fn worker_args(
    session_id: &str,
    path: &str,
    mtime: f64,
    tty: &str,
    kwargs: &Map<String, Value>,
    offset: u64,
    owner: i64,
) -> Vec<String> {
    vec![
        "--worker".to_string(),
        session_id.to_string(),
        path.to_string(),
        format!("{:?}", mtime),
        tty.to_string(),
        Value::Object(kwargs.clone()).to_string(),
        offset.to_string(),
        owner.to_string(),
    ]
}

/// Starts this same binary as a detached worker: new session, no stdio, never waited on.
pub fn spawn_worker(
    session_id: &str,
    path: &str,
    mtime: f64,
    tty: &str,
    kwargs: &Map<String, Value>,
    offset: u64,
    owner: i64,
) -> R<()> {
    let exe = std::env::current_exe().map_err(|error| io_text(&error, "idle-compact"))?;
    let mut command = Command::new(&exe);
    command
        .args(worker_args(
            session_id, path, mtime, tty, kwargs, offset, owner,
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| io_text(&error, &exe.to_string_lossy()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_args_put_the_mode_flag_first_and_the_offset_last() {
        let kwargs = json!({"tokens": 5})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let args = worker_args("s1", "/t.jsonl", 12.5, "/dev/ttys1", &kwargs, 99, 4242);
        assert_eq!(args[0], "--worker");
        assert_eq!(args[3], "12.5");
        assert_eq!(args[5], "{\"tokens\":5}");
        assert_eq!(args[6], "99");
        assert_eq!(args[7], "4242");
    }

    #[test]
    fn worker_args_round_trip_through_the_parsers() {
        let kwargs = json!({"tokens": 5})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let args = worker_args(
            "s1",
            "/t.jsonl",
            1733750000.25,
            "/dev/ttys1",
            &kwargs,
            4096,
            4242,
        );
        assert_eq!(parse_mtime(&args[3]).unwrap(), 1733750000.25);
        assert_eq!(parse_outcome_kwargs(&args[5]), Some(kwargs));
        assert_eq!(parse_offset(&args[6]).unwrap(), 4096);
        assert_eq!(parse_owner(&args[7]).unwrap(), 4242);
    }

    #[test]
    fn bad_outcome_json_becomes_none() {
        assert_eq!(parse_outcome_kwargs("{not json"), None);
        assert_eq!(parse_outcome_kwargs("[1]"), None);
    }

    #[test]
    fn too_few_arguments_report_python_style_error() {
        let args = vec!["a".to_string(), "b".to_string()];
        assert_eq!(
            required_args(&args).unwrap_err(),
            "not enough values to unpack (expected 4, got 2)"
        );
    }

    #[test]
    fn bad_numbers_report_python_style_errors() {
        assert_eq!(
            parse_offset("x").unwrap_err(),
            "invalid literal for int() with base 10: 'x'"
        );
        assert_eq!(
            parse_mtime("x").unwrap_err(),
            "could not convert string to float: 'x'"
        );
    }
}
