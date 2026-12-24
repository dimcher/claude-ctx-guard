//! PostToolUse hook for MCP tools: keeps one huge connector result out of the main context.
//!
//! Rust port of hooks/output-budget (Python). A text result over OUTPUT_BUDGET_BYTES in the main
//! thread is saved to a spill file and the model gets the head, the tail and the path. Subagents,
//! exempt tools and results with non-text blocks are left alone. Fails open on any error.
mod config;
mod payload;
mod spill;
mod text;

use config::Mode;
use ctx_guard_common::crash::guard;
use ctx_guard_common::log_event;
use ctx_guard_common::pyjson;
use ctx_guard_common::pyjson::{ParseError, Value};
use serde_json::json;

const HOOK: &str = "output-budget";
const ERROR_TEXT_CHARS: usize = 200;

fn main() {
    guard(HOOK, run_hook);
}

fn run_hook() {
    let mode = config::mode();
    if mode == Mode::Off {
        return;
    }
    restrict_file_permissions();
    match run(mode) {
        Ok(Some(output)) => println!("{}", output),
        Ok(None) => {}
        Err(error) => log_failure(&error),
    }
}

#[cfg(unix)]
fn restrict_file_permissions() {
    unsafe {
        libc::umask(0o077);
    }
}

#[cfg(not(unix))]
fn restrict_file_permissions() {}

fn run(mode: Mode) -> Result<Option<String>, String> {
    let value = payload::read_stdin_value()?;
    decide(&value, mode)
}

fn log_failure(error: &str) {
    let shown: String = error.chars().take(ERROR_TEXT_CHARS).collect();
    log_event(HOOK, "mcp_error", json!({ "error": shown }));
}

fn decide(value: &Value, mode: Mode) -> Result<Option<String>, String> {
    let payload = payload::require_dict(value)?;
    let tool_name = payload::tool_name(payload)?;
    if !tool_name.starts_with("mcp__") {
        return Ok(None);
    }
    let Some(text) = payload::response_text(payload.get("tool_response")) else {
        return Ok(None);
    };
    let size = text.len() as u64;
    let budget = config::budget_bytes();
    if size <= budget {
        return Ok(None);
    }
    if let Some(reason) = skip_reason(payload, &tool_name) {
        log_event(
            HOOK,
            "mcp_skip",
            json!({ "tool": tool_name, "bytes": size, "reason": reason }),
        );
        return Ok(None);
    }
    if mode == Mode::Log {
        let (head_bytes, tail_bytes) = config::shown_bytes(budget);
        log_event(
            HOOK,
            "mcp_would_trim",
            json!({ "tool": tool_name, "bytes": size, "bytes_shown": head_bytes.saturating_add(tail_bytes) }),
        );
        return Ok(None);
    }
    trim(&tool_name, &text, size, budget).map(Some)
}

fn skip_reason(payload: &Value, tool_name: &str) -> Option<&'static str> {
    if payload::is_subagent(payload) {
        return Some("subagent");
    }
    if config::exempt_prefixes()
        .iter()
        .any(|prefix| tool_name.starts_with(prefix.as_str()))
    {
        return Some("exempt");
    }
    None
}

fn trim(tool_name: &str, result: &str, size: u64, budget: u64) -> Result<String, String> {
    let (head_bytes, tail_bytes) = config::shown_bytes(budget);
    let path = spill::write(tool_name, result)?;
    let bytes_shown = head_bytes.saturating_add(tail_bytes);
    log_event(
        HOOK,
        "mcp_trim",
        json!({ "tool": tool_name, "bytes": size, "bytes_shown": bytes_shown }),
    );
    let short = short_version(result, size, &path, head_bytes, tail_bytes)?;
    Ok(post_tool_output(&short))
}

fn short_version(
    result: &str,
    size: u64,
    path: &str,
    head_bytes: u64,
    tail_bytes: u64,
) -> Result<String, String> {
    let head = text::head_of(result, head_bytes);
    let tail = if tail_bytes > 0 {
        text::tail_of(result, tail_bytes)
    } else {
        String::new()
    };
    let note = text::cut_note(size, &head, &tail, path, looks_like_json(result)?);
    Ok(format!("{}{}{}", head, note, tail))
}

fn looks_like_json(result: &str) -> Result<bool, String> {
    match pyjson::parse(result) {
        Ok(_) => Ok(true),
        Err(ParseError::Syntax(_)) => Ok(false),
        Err(ParseError::Depth(message)) => Err(message),
    }
}

fn post_tool_output(output: &str) -> String {
    format!(
        "{{\"hookSpecificOutput\": {{\"hookEventName\": \"PostToolUse\", \"updatedToolOutput\": {}}}}}",
        pyjson::quote(output, true)
    )
}
