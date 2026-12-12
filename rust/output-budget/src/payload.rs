//! Reading the hook payload and pulling the tool name and result text out of it.
use std::io::Read;

use ctx_guard_common::pyjson::{self, ParseError, Value};

pub type Dict<'a> = &'a Value;

pub fn read_stdin_value() -> Result<Value, String> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    let text = decode_utf8(&bytes)?;
    pyjson::parse(&text).map_err(|error| match error {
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

pub fn require_dict(payload: &Value) -> Result<Dict<'_>, String> {
    match payload {
        Value::Dict(_) => Ok(payload),
        other => Err(format!(
            "'{}' object has no attribute 'get'",
            other.python_type()
        )),
    }
}

/// The tool name, or "" when it is missing or falsy; a truthy non-string fails like Python's `.startswith` would.
pub fn tool_name(payload: Dict) -> Result<String, String> {
    match payload.get("tool_name") {
        Some(Value::Str(name)) => Ok(name.clone()),
        Some(other) if other.truthy() => Err(format!(
            "'{}' object has no attribute 'startswith'",
            other.python_type()
        )),
        _ => Ok(String::new()),
    }
}

pub fn is_subagent(payload: Dict) -> bool {
    payload.get("agent_id").is_some_and(Value::truthy)
}

fn is_text_block(block: &Value) -> bool {
    matches!(block, Value::Dict(_))
        && matches!(block.get("type"), Some(Value::Str(kind)) if kind == "text")
        && matches!(block.get("text"), Some(Value::Str(_)))
}

fn content_blocks(response: &Value) -> Option<&Vec<Value>> {
    match response {
        Value::List(blocks) => Some(blocks),
        Value::Dict(_) => match response.get("content") {
            Some(Value::List(blocks)) => Some(blocks),
            _ => None,
        },
        _ => None,
    }
}

fn joined_text(blocks: &[Value]) -> Option<String> {
    if !blocks.iter().all(is_text_block) {
        return None;
    }
    let parts: Vec<&str> = blocks
        .iter()
        .filter_map(|block| match block.get("text") {
            Some(Value::Str(text)) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    Some(parts.join("\n"))
}

/// Plain text of an MCP result, or None when it holds anything but text (an image, a resource).
pub fn response_text(response: Option<&Value>) -> Option<String> {
    let response = response?;
    if let Value::Str(text) = response {
        return Some(text.clone());
    }
    if let Some(blocks) = content_blocks(response) {
        return joined_text(blocks);
    }
    match response {
        Value::Dict(_) => Some(pyjson::dumps(response, false)),
        _ => None,
    }
}
