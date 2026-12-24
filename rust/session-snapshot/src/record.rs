//! The outcome record and the log row, laid out like the Python hook's `json.dumps` output.
use ctx_guard_common::logfile;
use ctx_guard_common::pyjson::{dumps, Value};
use ctx_guard_common::surrogates::restore_surrogates;
use ctx_guard_common::{now_secs, state_dir};

pub const SOURCE: &str = "session-snapshot";

fn pair(key: &str, value: Value) -> (String, Value) {
    (key.to_string(), value)
}

fn text(value: &str) -> Value {
    Value::Str(value.to_string())
}

fn current_dir_text() -> Option<Value> {
    let dir = std::env::current_dir().ok()?;
    Some(Value::Str(dir.to_string_lossy().into_owned()))
}

/// None when the working folder cannot be read, where Python's `os.getcwd()` raises.
pub fn build(payload: &Value, session_id: &Value, tokens: i64) -> Option<Value> {
    let fallback_cwd = current_dir_text()?;
    let cwd = payload.get("cwd").cloned().unwrap_or(fallback_cwd);
    Some(Value::Dict(vec![
        pair("ts", Value::Float(now_secs())),
        pair("tokens", Value::Int(tokens.to_string())),
        pair("compacted", Value::Bool(false)),
        pair("cwd", cwd),
        pair("session_id", session_id.clone()),
        pair("source", text(SOURCE)),
    ]))
}

pub fn line_of(record: &Value) -> String {
    restore_surrogates(&dumps(record, true))
}

fn log_row(result: &str, session_id: &Value, tokens: Option<i64>) -> String {
    let mut fields = vec![
        pair("ts", Value::Float(now_secs())),
        pair("hook", text(SOURCE)),
        pair("result", text(result)),
        pair("session_id", session_id.clone()),
    ];
    if let Some(tokens) = tokens {
        fields.push(pair("tokens", Value::Int(tokens.to_string())));
    }
    line_of(&Value::Dict(fields))
}

pub fn log_result(result: &str, session_id: &Value, tokens: Option<i64>) {
    let _ = logfile::append_line(
        &state_dir().join("log.jsonl"),
        &log_row(result, session_id, tokens),
    );
}

pub fn same_session(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Str(a), Value::Str(b)) => a == b,
        _ => line_of(left) == line_of(right),
    }
}
