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
use ctx_guard_common::decode_ignoring_errors;
use ctx_guard_common::hookenv::{context_guard_off, prune_spill, SPILL_KEEP_SECONDS};
use ctx_guard_common::pyjson::{dumps, from_serde};
use ctx_guard_common::trim_check::wrapper_needed;
use ctx_guard_common::{is_truthy, parse_lenient};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::env;
use std::fs;
use std::io::{self, Read as _, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const HOOK: &str = "context-guard";

const BASH_BUDGET: usize = 8000;
const READ_BUDGET: u64 = 60000;
const READ_LINES: usize = 500;
const IMAGE_BUDGET: u64 = 250000;
const IMAGE_EXTS: [&str; 5] = [".png", ".jpg", ".jpeg", ".gif", ".webp"];
const TRANSCRIPT_TAIL: usize = 400;
const TOP_RESULTS: usize = 5;
const WAIT_TICKS: u32 = 100;
const WAIT_SECONDS: u32 = 5;
const FILTER_BUDGET: u32 = 8000;
const FILTER_HEAD: u32 = 3000;
const FILTER_TAIL: u32 = 2000;

#[cfg(unix)]
fn home_path(rel: &str) -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
        .join(rel)
}

#[cfg(windows)]
fn home_path(rel: &str) -> PathBuf {
    ctx_guard_common::home_path(rel)
}

fn state_dir() -> PathBuf {
    home_path(".claude/context-guard")
}

fn spill_dir() -> PathBuf {
    state_dir().join("spill")
}

fn filter_hook() -> PathBuf {
    home_path(".claude/scripts/hooks/context-guard-filter")
}

fn filter_bin() -> PathBuf {
    home_path(&format!(
        ".claude/scripts/bin/context-guard-filter{}",
        env::consts::EXE_SUFFIX
    ))
}

fn shrink_cmd() -> PathBuf {
    home_path(".claude/scripts/bin/shrink")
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

fn spill_path() -> PathBuf {
    let _ = fs::create_dir_all(spill_dir());
    prune_spill(&spill_dir(), SPILL_KEEP_SECONDS);
    spill_dir().join(format!("bash-{}-{}.txt", now_millis(), std::process::id()))
}

fn shell_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".into();
    }
    let safe = s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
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

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    path.is_file() && unsafe { libc::access(c_path.as_ptr(), libc::X_OK) } == 0
}

/// Windows Python's `os.access(path, os.X_OK)` only asks whether the file exists.
#[cfg(windows)]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

/// A path bash can use as is, like `shell_path` in the Python hook: Git Bash reads C:/x/y.
#[cfg(unix)]
fn shell_path(path: &str) -> String {
    path.to_string()
}

#[cfg(windows)]
fn shell_path(path: &str) -> String {
    path.replace('\\', "/")
}

fn recorded_python() -> Option<PathBuf> {
    let text = fs::read_to_string(state_dir().join("python")).ok()?;
    let path = PathBuf::from(text.trim());
    is_executable_file(&path).then_some(path)
}

fn macos_stub_path() -> PathBuf {
    env::var_os("CTX_GUARD_MACOS_PYTHON_STUB")
        .filter(|path| !path.is_empty())
        .map_or_else(|| PathBuf::from("/usr/bin/python3"), PathBuf::from)
}

fn is_macos_python_stub(path: &Path) -> bool {
    cfg!(target_os = "macos") && is_stub_given(path, &macos_stub_path(), "/usr/bin/xcode-select")
}

fn is_stub_given(path: &Path, stub: &Path, xcode_select: &str) -> bool {
    path == stub
        && !Command::new(xcode_select)
            .arg("-p")
            .output()
            .is_ok_and(|out| out.status.success())
}

fn python3_on_path() -> Option<PathBuf> {
    python3_in(&env::var_os("PATH")?)
}

fn python3_in(paths: &std::ffi::OsStr) -> Option<PathBuf> {
    env::split_paths(paths)
        .map(|dir| dir.join("python3"))
        .find(|path| is_executable_file(path) && !is_macos_python_stub(path))
}

fn python_command() -> Option<String> {
    if let Some(path) = recorded_python().filter(|path| !is_macos_python_stub(path)) {
        return Some(shell_quote(&shell_path(&path.to_string_lossy())));
    }
    if cfg!(target_os = "macos") && python3_on_path().is_none() {
        return None;
    }
    Some("python3".to_string())
}

fn filter_launch(spill: &str, marker: &str) -> Option<String> {
    if is_executable_file(&filter_bin()) {
        return Some(format!(
            "{} {} {}",
            shell_quote(&shell_path(&filter_bin().to_string_lossy())),
            spill,
            marker
        ));
    }
    Some(format!(
        "{} -I {} {} {}",
        python_command()?,
        shell_quote(&shell_path(&filter_hook().to_string_lossy())),
        spill,
        marker
    ))
}

/// Shell function that moves a byte position in the spill file back to the start of its UTF-8 character.
fn char_start_function(spill: &str) -> String {
    format!(
        concat!(
            "__cg_start() {{ __cg_s=$1; for __cg_k in 1 2 3; do ",
            "__cg_b=$(($(tail -c +$__cg_s {spill} | head -c 1 | od -An -tu1))) || break; ",
            "if [ $__cg_b -ge 128 ] && [ $__cg_b -lt 192 ]; then __cg_s=$((__cg_s - 1)); else break; fi; done; }}"
        ),
        spill = spill
    )
}

/// Shell function that waits for the filter's last print. The clock ends it too, as many short sleeps
/// take longer than they say; SECONDS can have a fraction in zsh.
fn wait_function(marker: &str) -> String {
    format!(
        concat!(
            "__cg_until() {{ __cg_i=0; {now}__cg_from=$__cg_now; ",
            "while [ ! -e {marker} ] && [ $__cg_i -lt {ticks} ] && [ $((__cg_now - __cg_from)) -lt {seconds} ]; ",
            "do sleep 0.05; __cg_i=$((__cg_i + 1)); {now}done; }}"
        ),
        now = "__cg_now=${SECONDS-0}; __cg_now=${__cg_now%.*}; ",
        marker = marker,
        ticks = WAIT_TICKS,
        seconds = WAIT_SECONDS
    )
}

/// Shell functions for a background process that keeps the stream open: the filter cannot finish, so the
/// shell prints what the filter still holds back, from the spill file, and no more than the size it measured.
/// Only the side that creates the claim file prints the rest, so it is never shown twice.
fn late_output(spill: &str, claim: &str) -> String {
    format!(
        concat!(
            "__cg_rest() {{ tail -c +$__cg_s {spill} | head -c $((__cg_n - __cg_s + 1)) || :; }}\n",
            "__cg_late() {{ [ -f {spill} ] || return 0; ",
            "if ! (set -C; : > {claim}) 2>/dev/null && [ -e {claim} ]; then __cg_until; return 0; fi; ",
            "__cg_n=$(($(wc -c < {spill}))); ",
            "if [ $__cg_n -gt {budget} ]; then ",
            "printf '\\n\\n[context-guard: %s bytes of output so far, and a background process still holds the stream. Showing the first {head} and last {tail}. Full output: %s. Grep it or read only the part you need.]\\n\\n' \"$__cg_n\" {spill}; ",
            "__cg_start $((__cg_n - {tail} + 1)); __cg_rest; return 0; fi; ",
            "if [ $__cg_n -gt {head} ]; then __cg_start {after_head}; __cg_rest; fi; ",
            "printf '\\n[context-guard: a background process still holds the stream. Its later output goes to %s.]\\n' {spill}; }}"
        ),
        spill = spill,
        claim = claim,
        budget = FILTER_BUDGET,
        head = FILTER_HEAD,
        tail = FILTER_TAIL,
        after_head = FILTER_HEAD + 1
    )
}

fn bash_wrapper(command: &str, path: &Path) -> Option<String> {
    let path = shell_path(&path.to_string_lossy());
    let spill = shell_quote(&path);
    let marker = shell_quote(&format!("{}.done", path));
    let claim = shell_quote(&format!("{}.claim", path));
    let wait = format!(
        concat!(
            "__cg_wait() {{ __cg_ec=$?; [ -n \"${{__cg_done-}}\" ] && return $__cg_ec; __cg_done=1; ",
            "exec 1>&8 2>&9 7>&-; __cg_until; [ -e {marker} ] || __cg_late; ",
            "if [ -e {marker} ]; then rm -f {marker} {claim}; fi; return $__cg_ec; }}"
        ),
        marker = marker,
        claim = claim
    );
    let stream = format!(
        "{} || {{ cat; : > {marker}; }}",
        filter_launch(&spill, &marker)?
    );
    let functions = [
        char_start_function(&spill),
        wait_function(&marker),
        late_output(&spill, &claim),
        wait,
    ]
    .join("\n");
    Some(format!(
        "__cg_f={spill}\nexec 8>&1 9>&2\nexec 7> >({stream})\n{functions}\ntrap __cg_wait EXIT\ntrap '__cg_wait; exit 143' TERM HUP INT\n{{\n{command}\n}} >&7 2>&1\n__cg_wait"
    ))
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
    updated.insert("command".into(), json!(bash_wrapper(command, &path)?));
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

/// CONTEXT_GUARD_READ=off|log|trim; anything else counts as trim. Mirrors hooks/context-guard.
fn read_mode() -> &'static str {
    let value = env::var("CONTEXT_GUARD_READ")
        .map(|value| ctx_guard_common::pyint::py_strip(&value).to_ascii_lowercase())
        .unwrap_or_else(|_| "trim".to_string());
    match value.as_str() {
        "off" => "off",
        "log" => "log",
        _ => "trim",
    }
}

fn guard_image(
    tool_input: &Map<String, Value>,
    path: &str,
    size: u64,
    mode: &str,
) -> Option<Value> {
    let base = Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if base.contains("-small") || size <= IMAGE_BUDGET {
        return None;
    }
    if mode == "log" {
        log_event("image_would_shrink", json!({ "path": path, "bytes": size }));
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
    mode: &str,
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
    if mode == "log" {
        log_event(
            "read_would_trim",
            json!({ "path": path, "bytes": size, "lines": READ_LINES }),
        );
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
    let mode = read_mode();
    if mode == "off" {
        return None;
    }
    let lower = path.to_ascii_lowercase();
    if IMAGE_EXTS.iter().any(|e| lower.ends_with(e)) {
        return guard_image(&tool_input, path, size, mode);
    }
    guard_text_read(payload, &tool_input, path, size, mode)
}

const TAIL_BLOCK_BYTES: u64 = 65536;

fn read_blocks_from_end(
    file: &mut fs::File,
    wanted_newlines: usize,
) -> io::Result<(Vec<u8>, bool)> {
    let mut position = file.seek(SeekFrom::End(0))?;
    let mut blocks: Vec<Vec<u8>> = Vec::new();
    let mut newlines = 0usize;
    while position > 0 && newlines < wanted_newlines {
        let size = TAIL_BLOCK_BYTES.min(position);
        position -= size;
        file.seek(SeekFrom::Start(position))?;
        let mut block = vec![0u8; size as usize];
        file.read_exact(&mut block)?;
        newlines += block.iter().filter(|byte| **byte == b'\n').count();
        blocks.push(block);
    }
    blocks.reverse();
    Ok((blocks.concat(), position == 0))
}

fn last_lines_of(data: &[u8], count: usize, whole_file: bool) -> Vec<String> {
    let mut pieces: Vec<&[u8]> = data.split(|byte| *byte == b'\n').collect();
    if pieces.last().is_some_and(|piece| piece.is_empty()) {
        pieces.pop();
    }
    if !whole_file && !pieces.is_empty() {
        pieces.remove(0);
    }
    let start = pieces.len().saturating_sub(count);
    pieces[start..]
        .iter()
        .map(|piece| decode_ignoring_errors(piece))
        .collect()
}

fn tail_lines(path: &Path, count: usize) -> Vec<String> {
    let Ok(mut file) = fs::File::open(path) else {
        return Vec::new();
    };
    match read_blocks_from_end(&mut file, count + 2) {
        Ok((data, whole_file)) => last_lines_of(&data, count, whole_file),
        Err(_) => Vec::new(),
    }
}

fn block_size(block: &Value) -> usize {
    if block.get("type") == Some(&json!("image")) {
        return 6000;
    }
    dumps(&from_serde(block), false).chars().count()
}

fn content_size(content: &Value) -> usize {
    match content {
        Value::String(s) => s.chars().count(),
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
                    let size = content_size(block.get("content").unwrap_or(&Value::Null));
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
        .map(|input| dumps(&from_serde(input), false))
        .unwrap_or_else(|| "{}".to_string())
        .chars()
        .take(120)
        .collect::<String>();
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

#[cfg(unix)]
fn owner_only_umask() {
    unsafe {
        libc::umask(0o077);
    }
}

#[cfg(windows)]
fn owner_only_umask() {}

fn run_hook() {
    owner_only_umask();
    if context_guard_off() {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn write_file(dir: &Path, name: &str, body: &[u8]) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, body).unwrap();
        path
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("cg-main-{}-{}", std::process::id(), name));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn shell_quote_treats_the_same_characters_as_safe_as_python_shlex() {
        assert_eq!(shell_quote("a@b"), "a@b");
        assert_eq!(shell_quote("a_%+=:,./-b9"), "a_%+=:,./-b9");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn text_is_counted_in_characters() {
        assert_eq!(content_size(&json!("\u{e9}".repeat(10))), 10);
    }

    #[test]
    fn blocks_are_counted_as_python_json_text() {
        let block = json!({"type": "text", "text": "\u{e9}"});
        assert_eq!(
            content_size(&json!([block])),
            "{\"type\": \"text\", \"text\": \"\u{e9}\"}".chars().count()
        );
    }

    #[test]
    fn a_missing_content_counts_like_python_none() {
        assert_eq!(content_size(&Value::Null), 4);
    }

    #[test]
    fn the_last_lines_come_back_in_order_from_a_big_file() {
        let dir = scratch("tail");
        let body: String = (0..30000)
            .map(|n| format!("line {n} \u{e9}\u{20ac}\n"))
            .collect();
        let path = write_file(&dir, "t.jsonl", body.as_bytes());
        let lines = tail_lines(&path, 400);
        assert_eq!(lines.len(), 400);
        assert_eq!(lines[0], "line 29600 \u{e9}\u{20ac}");
        assert_eq!(lines[399], "line 29999 \u{e9}\u{20ac}");
    }

    #[test]
    fn a_short_file_returns_every_line_and_drops_invalid_bytes() {
        let dir = scratch("short");
        let path = write_file(&dir, "t.jsonl", b"ok\xffgood\nnext");
        assert_eq!(tail_lines(&path, 400), vec!["okgood", "next"]);
    }

    #[test]
    fn a_missing_file_gives_no_lines() {
        assert!(tail_lines(Path::new("/no/such/file"), 5).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn the_filter_is_chosen_by_the_exec_bit_and_falls_back_to_python() {
        use std::os::unix::fs::PermissionsExt;
        let home = scratch("home");
        let bin_dir = home.join(".claude/scripts/bin");
        fs::create_dir_all(&bin_dir).unwrap();
        env::set_var("HOME", &home);
        let bin = write_file(&bin_dir, "context-guard-filter", b"#!/bin/sh\ncat\n");
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(filter_launch("S", "M").unwrap().starts_with("python3 -I "));
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(filter_launch("S", "M")
            .unwrap()
            .starts_with(&bin.to_string_lossy().into_owned()));
    }

    #[cfg(unix)]
    #[test]
    fn the_stub_rule_needs_the_stub_path_and_a_failing_xcode_select() {
        let stub = Path::new("/usr/bin/python3");
        assert!(is_stub_given(stub, stub, "/usr/bin/false"));
        assert!(!is_stub_given(stub, stub, "/usr/bin/true"));
        assert!(!is_stub_given(
            Path::new("/opt/py/python3"),
            stub,
            "/usr/bin/false"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn python3_is_found_only_where_an_executable_one_exists() {
        use std::os::unix::fs::PermissionsExt;
        let empty = scratch("empty-path");
        assert!(python3_in(empty.as_os_str()).is_none());
        let with_python = scratch("python-path");
        let python = write_file(&with_python, "python3", b"#!/bin/sh\n");
        fs::set_permissions(&python, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(python3_in(with_python.as_os_str()), Some(python));
    }

    #[cfg(windows)]
    #[test]
    fn the_filter_exe_is_chosen_when_present_and_python_runs_without_it() {
        let home = scratch("home-exe");
        let bin_dir = home.join(".claude/scripts/bin");
        fs::create_dir_all(&bin_dir).unwrap();
        env::set_var("USERPROFILE", &home);
        // Windows CI has no `python3` on PATH (only `python` via the `py` launcher),
        // so put a fake one there to make the fallback deterministic.
        let python_dir = scratch("python3-path");
        write_file(&python_dir, "python3", b"");
        let original_path = env::var_os("PATH").unwrap_or_default();
        let mut path = env::split_paths(&original_path).collect::<Vec<_>>();
        path.insert(0, python_dir);
        env::set_var("PATH", env::join_paths(path).unwrap());
        assert!(filter_launch("S", "M").unwrap().starts_with("python3 -I "));
        write_file(&bin_dir, "context-guard-filter.exe", b"");
        let launch = filter_launch("S", "M").unwrap();
        assert!(launch.contains("/.claude/scripts/bin/context-guard-filter.exe"));
        assert!(!launch.contains('\\'));
        env::set_var("PATH", original_path);
    }

    #[cfg(windows)]
    #[test]
    fn shell_paths_use_forward_slashes() {
        assert_eq!(
            shell_path(r"C:\Users\me/.claude\spill"),
            "C:/Users/me/.claude/spill"
        );
    }
}
