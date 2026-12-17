use std::env;
use std::time::{Duration, Instant};

use ctx_guard_common::config::{resolve, ConfigValue};
use ctx_guard_common::pyint::py_strip;

const DEFAULT_BUDGET_MS: i64 = 800;
const LONGEST_BUDGET_MS: i64 = 10_000_000_000;

/// The recall settings, resolved through the shared config chain.
pub struct Config {
    pub enabled: bool,
    pub prompts: i64,
    pub max_snippets: usize,
    pub max_chars: i64,
    pub tokenizer: String,
    pub project_scope: bool,
    pub vectors: bool,
}

fn int_setting(key: &str, default: i64) -> i64 {
    resolve(key).map_or(default, |(value, _)| value.as_i64())
}

fn text_setting(key: &str, default: &str) -> String {
    match resolve(key) {
        Some((ConfigValue::Text(text), _)) => text.to_string(),
        _ => default.to_string(),
    }
}

impl Config {
    pub fn load() -> Config {
        Config {
            enabled: int_setting("recall_enabled", 0) != 0,
            prompts: int_setting("recall_prompts", 3),
            max_snippets: int_setting("recall_max_snippets", 2).max(0) as usize,
            max_chars: int_setting("recall_max_chars", 6000),
            tokenizer: text_setting("recall_tokenizer", "unicode61"),
            project_scope: text_setting("recall_scope", "session") == "project",
            vectors: int_setting("recall_vectors", 0) != 0,
        }
    }
}

/// Python's `int(text)` for ASCII text: surrounding whitespace, a sign and single underscores between digits are fine.
fn parse_python_int(text: &str) -> Option<i64> {
    let trimmed = py_strip(text);
    let digits = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    let well_formed = !digits.starts_with('_') && !digits.ends_with('_') && !digits.contains("__");
    if !well_formed || !digits.chars().all(|c| c.is_ascii_digit() || c == '_') {
        return None;
    }
    trimmed.replace('_', "").parse().ok()
}

fn budget_ms() -> i64 {
    env::var("HOOK_TIME_BUDGET_MS")
        .ok()
        .and_then(|raw| parse_python_int(&raw))
        .unwrap_or(DEFAULT_BUDGET_MS)
}

/// The moment the hook must stop working, HOOK_TIME_BUDGET_MS after it started.
pub fn deadline_from(start: Instant) -> Instant {
    let millis = budget_ms().clamp(0, LONGEST_BUDGET_MS);
    start + Duration::from_millis(millis as u64)
}
