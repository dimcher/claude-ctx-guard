//! Keeps big tool output out of the context so autocompact cannot thrash.
//!
//! Rust port of hooks/context-guard (Python). Behavior parity:
//! - PreToolUse Bash: wrap the command so output streams through context-guard-filter
//!   and spills to a file (skip background/empty/exec commands).
//! - PreToolUse Read: cap large text reads to READ_LINES; shrink big images first.
//! - SessionStart (source compact): name the biggest tool results before the compact.
//!
//! Reads hook JSON on stdin, writes hook JSON on stdout. Fails open on any error.
use ctx_guard_common::compact_points;
use ctx_guard_common::crash::guard;
use ctx_guard_common::trim_check::wrapper_needed;
use ctx_guard_common::{is_truthy, parse_lenient};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::env;
use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const HOOK: &str = "context-guard";

const BASH_BUDGET: usize = 8000;
const READ_BUDGET: u64 = 60000;
const READ_LINES: usize = 500;
const IMAGE_BUDGET: u64 = 250000;
const IMAGE_EXTS: [&str; 5] = [".png", ".jpg", ".jpeg", ".gif", ".webp"];
const SPILL_KEEP_SECONDS: f64 = 3.0 * 24.0 * 3600.0;
const TRANSCRIPT_TAIL: usize = 400;
const TOP_RESULTS: usize = 5;
const WAIT_TICKS: u32 = 100;

fn home() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn state_dir() -> PathBuf {
    home().join(".claude/context-guard")
}

fn spill_dir() -> PathBuf {
    state_dir().join("spill")
}

fn filter_hook() -> PathBuf {
    home().join(".claude/scripts/hooks/context-guard-filter")
}

fn filter_bin() -> PathBuf {
    home().join(".claude/scripts/bin/context-guard-filter")
}

fn shrink_cmd() -> PathBuf {
    home().join(".claude/scripts/bin/shrink")
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn log_event(kind: &str, detail: Value) {
    ctx_guard_common::log_event("context-guard", kind, detail);
}

fn pre_tool_output(updated_input: Option<&Value>, note: Option<&str>) -> Value {
    let mut out = Map::new();
    out.insert("hookEventName".into(), json!("PreToolUse"));
    if let Some(ui) = updated_input {
        out.insert("updatedInput".into(), ui.clone());
    }
    if let Some(n) = note {
        out.insert("additionalContext".into(), json!(n));
    }
    json!({ "hookSpecificOutput": Value::Object(out) })
}

fn is_main_thread(payload: &Value) -> bool {
    !payload.get("agent_id").is_some_and(is_truthy)
}

fn prune_spill() {
    let cutoff = now_secs() - SPILL_KEEP_SECONDS;
    if let Ok(entries) = fs::read_dir(spill_dir()) {
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata() {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs_f64())
                    .unwrap_or(f64::INFINITY);
                if mtime < cutoff {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
    }
}

fn spill_path() -> PathBuf {
    let _ = fs::create_dir_all(spill_dir());
    prune_spill();
    spill_dir().join(format!("bash-{}-{}.txt", now_millis(), std::process::id()))
}

fn shell_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".into();
    }
    let safe = s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_%+=:,./-".contains(c));
    if safe {
        s.into()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn exec_word_re() -> Regex {
    Regex::new(r"(?m)(^|[;&|(`{]|\b(?:then|do|else)\s)\s*(?:\w+=\S*\s+)*exec(\s|$)")
        .expect("static regex")
}

fn bash_should_skip(tool_input: &Map<String, Value>, re: &Regex) -> bool {
    let command = tool_input
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("");
    let background = tool_input.get("run_in_background").is_some_and(is_truthy);
    if background {
        return true;
    }
    if command.contains("__cg_f=") || re.is_match(command) {
        return true;
    }
    command.trim().is_empty()
}

fn bash_wrapper(command: &str, path: &Path) -> String {
    let spill = shell_quote(&path.to_string_lossy());
    let marker = shell_quote(&format!("{}.done", path.to_string_lossy()));
    let wait = format!(
        concat!(
            "__cg_wait() {{ __cg_ec=$?; [ -n \"$__cg_done\" ] && return $__cg_ec; __cg_done=1; ",
            "exec 1>&8 2>&9; __cg_i=0; ",
            "while [ ! -e {marker} ] && [ $__cg_i -lt {ticks} ]; do sleep 0.05; __cg_i=$((__cg_i + 1)); done; ",
            "rm -f {marker}; return $__cg_ec; }}"
        ),
        marker = marker,
        ticks = WAIT_TICKS
    );
    let stream = if filter_bin().is_file() {
        format!(
            "{} {} {}",
            shell_quote(&filter_bin().to_string_lossy()),
            spill,
            marker
        )
    } else {
        // Python fallback filter stays available.
        format!(
            "{} {} {}",
            shell_quote(&filter_hook().to_string_lossy()),
            spill,
            marker
        )
    };
    format!(
        "__cg_f={spill}\nexec 8>&1 9>&2\n{wait}\ntrap __cg_wait EXIT\ntrap '__cg_wait; exit 143' TERM HUP INT\n{{\n{command}\n}} > >({stream}) 2>&1\n__cg_wait"
    )
}

fn bash_wrap_mode() -> String {
    let value = env::var("CONTEXT_GUARD_BASH_WRAP")
        .map(|raw| raw.trim().to_lowercase())
        .unwrap_or_default();
    match value.as_str() {
        "on" | "off" => value,
        _ => "auto".to_string(),
    }
}

fn trim_not_trusted(payload: &Value) -> bool {
    payload
        .get("transcript_path")
        .and_then(Value::as_str)
        .is_none_or(wrapper_needed)
}

fn bash_wrap_enabled(payload: &Value) -> bool {
    match bash_wrap_mode().as_str() {
        "auto" => trim_not_trusted(payload),
        mode => mode == "on",
    }
}

fn guard_bash(payload: &Value, re: &Regex) -> Option<Value> {
    if !is_main_thread(payload) || !bash_wrap_enabled(payload) {
        return None;
    }
    let tool_input = payload
        .get("tool_input")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if bash_should_skip(&tool_input, re) {
        return None;
    }
    let command = tool_input.get("command")?.as_str()?;
    let path = spill_path();
    let mut updated = tool_input.clone();
    updated.insert("command".into(), json!(bash_wrapper(command, &path)));
    Some(pre_tool_output(Some(&Value::Object(updated)), None))
}

fn file_size(path: &str) -> u64 {
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn shrink_image(path: &str) -> Option<String> {
    let out = Command::new(shrink_cmd())
        .arg(path)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let small = stdout.trim().lines().last()?.trim().to_string();
    Path::new(&small).is_file().then_some(small)
}

fn guard_image(tool_input: &Map<String, Value>, path: &str, size: u64) -> Option<Value> {
    let base = Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if base.contains("-small") || size <= IMAGE_BUDGET {
        return None;
    }
    let Some(small) = shrink_image(path) else {
        log_event("shrink_failed", json!({ "path": path, "bytes": size }));
        return None;
    };
    log_event("image", json!({ "path": path, "bytes": size }));
    let note = format!(
        "context-guard: {path} was {size} bytes, so a shrunk copy was read instead: {small}. Read the original only if small text must be read exactly, and crop it first."
    );
    let mut updated = tool_input.clone();
    updated.insert("file_path".into(), json!(small));
    Some(pre_tool_output(Some(&Value::Object(updated)), Some(&note)))
}

fn has_paging(tool_input: &Map<String, Value>) -> bool {
    ["limit", "offset", "pages"]
        .iter()
        .any(|key| tool_input.get(*key).is_some_and(is_truthy))
}

fn guard_text_read(
    payload: &Value,
    tool_input: &Map<String, Value>,
    path: &str,
    size: u64,
) -> Option<Value> {
    if !is_main_thread(payload) || size <= READ_BUDGET {
        return None;
    }
    if has_paging(tool_input) {
        return None;
    }
    if path.to_ascii_lowercase().ends_with(".pdf") || path.to_ascii_lowercase().ends_with(".ipynb")
    {
        return None;
    }
    log_event("read", json!({ "path": path, "bytes": size }));
    let note = format!(
        "context-guard: {path} is {size} bytes, so only the first {READ_LINES} lines were read. Use offset/limit or Grep for the rest, or hand the whole file to a subagent."
    );
    let mut updated = tool_input.clone();
    updated.insert("limit".into(), json!(READ_LINES));
    Some(pre_tool_output(Some(&Value::Object(updated)), Some(&note)))
}

fn guard_read(payload: &Value) -> Option<Value> {
    let tool_input = payload
        .get("tool_input")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let path = tool_input
        .get("file_path")
        .and_then(Value::as_str)
        .unwrap_or("");
    let size = file_size(path);
    let lower = path.to_ascii_lowercase();
    if IMAGE_EXTS.iter().any(|e| lower.ends_with(e)) {
        return guard_image(&tool_input, path, size);
    }
    guard_text_read(payload, &tool_input, path, size)
}

fn tail_lines(path: &Path, count: usize) -> Vec<String> {
    // Read as bytes and lossy-convert: a single non-UTF8 byte must not
    // silently disable the post-compact note (Python uses errors="ignore").
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    let content = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = content.lines().collect();
    let start = lines.len().saturating_sub(count);
    lines[start..].iter().map(|l| l.to_string()).collect()
}

fn block_size(block: &Value) -> usize {
    if block.get("type") == Some(&json!("image")) {
        return 6000;
    }
    block.to_string().len()
}

fn content_size(content: &Value) -> usize {
    match content {
        Value::String(s) => s.len(),
        Value::Array(items) => items.iter().map(block_size).sum(),
        other => block_size(other),
    }
}

fn tool_uses_and_results(
    lines: &[String],
) -> (
    std::collections::HashMap<String, Value>,
    Vec<(String, usize)>,
) {
    let mut uses = std::collections::HashMap::new();
    let mut results: Vec<(String, usize)> = Vec::new();
    for line in lines {
        let Ok(parsed) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(Value::Array(blocks)) = parsed.get("message").and_then(|m| m.get("content"))
        else {
            continue;
        };
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("tool_use") => {
                    if let Some(id) = block.get("id").and_then(Value::as_str) {
                        uses.insert(id.to_string(), block.clone());
                    }
                }
                Some("tool_result") => {
                    let id = block
                        .get("tool_use_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let size = block.get("content").map(content_size).unwrap_or(0);
                    results.push((id, size));
                }
                _ => {}
            }
        }
    }
    (uses, results)
}

fn describe_use(use_block: Option<&Value>) -> String {
    let Some(u) = use_block else {
        return "unknown tool".into();
    };
    let hint = u
        .get("input")
        .map(|i| {
            let s = i.to_string();
            s.chars().take(120).collect::<String>()
        })
        .unwrap_or_default();
    format!(
        "{} {}",
        u.get("name").and_then(Value::as_str).unwrap_or("unknown"),
        hint
    )
}

fn biggest_results(transcript: &Path) -> Vec<String> {
    let lines = tail_lines(transcript, TRANSCRIPT_TAIL);
    let (uses, results) = tool_uses_and_results(&lines);
    let mut ranked: Vec<(String, usize)> = results;
    ranked.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
    ranked
        .into_iter()
        .take(TOP_RESULTS)
        .filter(|(_, size)| *size > BASH_BUDGET)
        .map(|(use_id, size)| format!("- {}KB: {}", size / 1000, describe_use(uses.get(&use_id))))
        .collect()
}

fn record_compact_point(transcript: &str) {
    let recorded = compact_points::record(transcript).filter(|tokens| *tokens != 0);
    if let Some(tokens) = recorded {
        log_event(
            "compact_point",
            json!({ "tokens": tokens, "window": compact_points::window_key() }),
        );
    }
}

fn after_compact(payload: &Value) -> Option<Value> {
    if payload.get("source") != Some(&json!("compact")) {
        return None;
    }
    let transcript = payload.get("transcript_path")?.as_str()?;
    let path = Path::new(transcript);
    if !path.is_file() {
        return None;
    }
    record_compact_point(transcript);
    let rows = biggest_results(path);
    if rows.is_empty() {
        return None;
    }
    log_event("compact", json!({ "top": rows }));
    let note = format!(
        "context-guard: these tool results filled the context before this compact. Do not run them again in the main thread. Use a subagent, Grep, or offset/limit instead:\n{}",
        rows.join("\n")
    );
    Some(json!({
        "hookSpecificOutput": {
            "hookEventName": "SessionStart",
            "additionalContext": note
        }
    }))
}

fn decide(payload: &Value, re: &Regex) -> Option<Value> {
    if payload.get("hook_event_name").and_then(Value::as_str) == Some("SessionStart") {
        return after_compact(payload);
    }
    match payload.get("tool_name").and_then(Value::as_str) {
        Some("Bash") => guard_bash(payload, re),
        Some("Read") => guard_read(payload),
        _ => None,
    }
}

fn main() {
    guard(HOOK, run_hook);
}

fn run_hook() {
    unsafe {
        libc::umask(0o077);
    }
    if env::var("CONTEXT_GUARD").as_deref() == Ok("off") {
        return;
    }
    let re = exec_word_re();
    let mut input = String::new();
    if io::stdin().read_to_string(&mut input).is_err() {
        return;
    }
    let result = parse_lenient(&input).and_then(|payload| decide(&payload, &re));
    if let Some(out) = result {
        println!("{}", out);
    }
}
