//! Reading the hook payload and the stream text inside the Bash response.
use std::io::Read;

use ctx_guard_common::pyjson::{self, ParseError, Value};

pub const STREAMS: [&str; 2] = ["stdout", "stderr"];

pub fn read_stdin_value() -> Result<Value, String> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    let text = decode_utf8(&bytes)?;
    pyjson::parse(&universal_newlines(&text)).map_err(|error| match error {
        ParseError::Syntax(message) | ParseError::Depth(message) => message,
    })
}

fn decode_utf8(bytes: &[u8]) -> Result<String, String> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok(text.to_string()),
        Err(error) => Err(utf8_error_text(bytes, &error)),
    }
}

fn utf8_error_text(bytes: &[u8], error: &std::str::Utf8Error) -> String {
    let at = error.valid_up_to();
    let reason = match error.error_len() {
        None => "unexpected end of data",
        Some(_) if (0x80..0xC2).contains(&bytes[at]) || bytes[at] > 0xF4 => "invalid start byte",
        Some(_) => "invalid continuation byte",
    };
    format!(
        "'utf-8' codec can't decode byte 0x{:02x} in position {}: {}",
        bytes[at], at, reason
    )
}

fn universal_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

pub fn require_dict(payload: &Value) -> Result<&Value, String> {
    match payload {
        Value::Dict(_) => Ok(payload),
        other => Err(format!(
            "'{}' object has no attribute 'get'",
            other.python_type()
        )),
    }
}

pub fn is_bash_call(payload: &Value) -> bool {
    matches!(payload.get("tool_name"), Some(Value::Str(name)) if name == "Bash")
}

pub fn is_subagent(payload: &Value) -> bool {
    payload.get("agent_id").is_some_and(Value::truthy)
}

pub fn tool_use_id(payload: &Value) -> Option<&str> {
    match payload.get("tool_use_id") {
        Some(Value::Str(id)) => Some(id),
        _ => None,
    }
}

pub fn bash_response(payload: &Value) -> Option<&Value> {
    payload
        .get("tool_response")
        .filter(|response| matches!(response, Value::Dict(_)))
}

pub fn stream_text<'a>(response: &'a Value, name: &str) -> &'a str {
    match response.get(name) {
        Some(Value::Str(text)) => text,
        _ => "",
    }
}

pub fn char_count(text: &str) -> usize {
    text.chars().count()
}

pub fn total_size(response: &Value) -> usize {
    STREAMS
        .iter()
        .map(|name| char_count(stream_text(response, name)))
        .sum()
}

pub fn transcript_path(payload: &Value) -> Option<&str> {
    match payload.get("transcript_path") {
        Some(Value::Str(path)) => Some(path),
        _ => None,
    }
}
