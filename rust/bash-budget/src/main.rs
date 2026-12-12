//! PostToolUse hook for Bash: keeps long command output out of the context without rewriting the command.
//!
//! Rust port of hooks/bash-budget (Python). Over BUDGET characters the model sees the head, up to
//! 20 error-looking lines from the hidden middle and the tail, and the full output goes to a spill
//! file. Output at or over BASH_MAX_OUTPUT_LENGTH is left to Claude Code. Fails open on any error.
mod config;
mod payload;
mod spill;
mod view;

use config::Mode;
use ctx_guard_common::crash::guard;
use ctx_guard_common::log_event;
use ctx_guard_common::pyjson;
use ctx_guard_common::pyjson::Value;
use ctx_guard_common::trim_check::record_trim;
use payload::{char_count, stream_text, STREAMS};
use serde_json::{json, Map};

const HOOK: &str = "bash-budget";
const BUDGET: usize = 8000;
const ERROR_TEXT_CHARS: usize = 200;

fn main() {
    guard(HOOK, run_hook);
}

fn run_hook() {
    let limit = match config::harness_limit() {
        Ok(limit) => limit,
        Err(message) => fail_import(&message),
    };
    let mode = config::mode();
    if mode == Mode::Off {
        return;
    }
    restrict_file_permissions();
    match run(limit, config::wants_log_only(mode)) {
        Ok(Some(output)) => println!("{}", output),
        Ok(None) => {}
        Err(error) => log_failure(&error),
    }
}

fn fail_import(message: &str) -> ! {
    eprintln!("{}", message);
    std::process::exit(1);
}

#[cfg(unix)]
fn restrict_file_permissions() {
    unsafe {
        libc::umask(0o077);
    }
}

#[cfg(not(unix))]
fn restrict_file_permissions() {}

fn run(limit: i128, log_only: bool) -> Result<Option<String>, String> {
    let value = payload::read_stdin_value()?;
    decide(&value, limit, log_only)
}

fn log_failure(error: &str) {
    let shown: String = error.chars().take(ERROR_TEXT_CHARS).collect();
    log_event(HOOK, "bash_error", json!({ "error": shown }));
}

fn response_shape(response: &Value) -> Map<String, serde_json::Value> {
    let Value::Dict(pairs) = response else {
        return Map::new();
    };
    pairs
        .iter()
        .map(|(key, value)| (key.clone(), shape_of(value)))
        .collect()
}

fn shape_of(value: &Value) -> serde_json::Value {
    match value {
        Value::Str(text) => json!(char_count(text)),
        other => json!(other.python_type()),
    }
}

fn has_long_stream(response: &Value) -> bool {
    STREAMS
        .iter()
        .any(|name| char_count(stream_text(response, name)) > view::HEAD + view::TAIL)
}

fn decide(value: &Value, limit: i128, log_only: bool) -> Result<Option<String>, String> {
    let payload = payload::require_dict(value)?;
    let Some(response) = payload::bash_response(payload).filter(|_| payload::is_bash_call(payload))
    else {
        return Ok(None);
    };
    let size = payload::total_size(response);
    if log_only {
        log_event(
            HOOK,
            "bash_shape",
            json!({ "bytes": size, "shape": response_shape(response) }),
        );
        return Ok(None);
    }
    if size <= BUDGET {
        return Ok(None);
    }
    if size as i128 >= limit {
        log_event(HOOK, "bash_skip_persisted", json!({ "bytes": size }));
        return Ok(None);
    }
    if !has_long_stream(response) {
        return Ok(None);
    }
    trim(payload, response, size).map(Some)
}

fn trim(payload: &Value, response: &Value, size: usize) -> Result<String, String> {
    let path = spill::write(response)?;
    log_event(HOOK, "bash_spill", json!({ "bytes": size }));
    let updated = trimmed_response(response, &path);
    note_trim(payload::transcript_path(payload), &path, response, &updated);
    Ok(post_tool_output(&updated))
}

fn trimmed_response(response: &Value, path: &str) -> Value {
    let Value::Dict(pairs) = response else {
        return response.clone();
    };
    Value::Dict(
        pairs
            .iter()
            .map(|pair| trimmed_pair(response, pair, path))
            .collect(),
    )
}

fn trimmed_pair(response: &Value, (key, value): &(String, Value), path: &str) -> (String, Value) {
    let text = stream_text(response, key);
    if STREAMS.contains(&key.as_str()) && !text.is_empty() {
        return (key.clone(), Value::Str(view::capped_view(text, key, path)));
    }
    (key.clone(), value.clone())
}

/// The first stream wins a tie, like Python's `max` over ("stdout", "stderr").
fn largest_stream(response: &Value) -> &'static str {
    let (stdout, stderr) = (
        stream_text(response, "stdout"),
        stream_text(response, "stderr"),
    );
    if char_count(stderr) > char_count(stdout) {
        "stderr"
    } else {
        "stdout"
    }
}

fn note_trim(transcript: Option<&str>, path: &str, response: &Value, updated: &Value) {
    let Some(transcript) = transcript else {
        return;
    };
    let name = largest_stream(response);
    record_trim(
        transcript,
        path,
        stream_text(response, name),
        stream_text(updated, name),
    );
}

fn post_tool_output(updated: &Value) -> String {
    format!(
        "{{\"hookSpecificOutput\": {{\"hookEventName\": \"PostToolUse\", \"updatedToolOutput\": {}}}}}",
        pyjson::dumps(updated, true)
    )
}
