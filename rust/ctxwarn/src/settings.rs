//! Tunables read from the environment and the shared config, with the Python hook's defaults.
use ctx_guard_common::config::resolve;
use std::env;
use std::path::PathBuf;
use std::time::Instant;

const DEFAULT_TOKENS: i64 = 60000;
const DEFAULT_COMPACTIONS: i64 = 2;
const DEFAULT_BUDGET_MS: i64 = 800;
const DEFAULT_COOLDOWN: f64 = 300.0;
const DEFAULT_CEILING: &str = "120000";

pub struct Settings {
    pub threshold: f64,
    pub compaction_limit: i64,
    pub budget_ms: i64,
    pub cooldown_seconds: f64,
    pub smart_warnings: bool,
    pub state_dir: PathBuf,
}

/// Python's `int(text)`: surrounding whitespace, a sign and single underscores between digits are fine.
pub fn parse_python_int(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    let digits = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    let well_formed = !digits.starts_with('_') && !digits.ends_with('_') && !digits.contains("__");
    if !well_formed || !digits.chars().all(|c| c.is_ascii_digit() || c == '_') {
        return None;
    }
    trimmed.replace('_', "").parse().ok()
}

fn env_int(key: &str, default: i64) -> i64 {
    env::var(key)
        .ok()
        .and_then(|raw| parse_python_int(&raw))
        .unwrap_or(default)
}

fn configured_threshold() -> f64 {
    match resolve("idle_compact_tokens") {
        Some((value, _)) if value.as_f64() != 0.0 => value.as_f64(),
        _ => env_int("CTXWARN_TOKENS", DEFAULT_TOKENS) as f64,
    }
}

fn state_dir() -> PathBuf {
    match env::var_os("CTXWARN_STATE_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => ctx_guard_common::home().join(".claude/scripts/hooks/.ctxwarn-state"),
    }
}

impl Settings {
    pub fn from_env() -> Settings {
        Settings {
            threshold: configured_threshold(),
            compaction_limit: env_int("CTXWARN_COMPACTIONS", DEFAULT_COMPACTIONS),
            budget_ms: env_int("HOOK_TIME_BUDGET_MS", DEFAULT_BUDGET_MS),
            cooldown_seconds: env_int("CTXWARN_COOLDOWN", DEFAULT_COOLDOWN as i64) as f64,
            smart_warnings: env::var("SMART_WARNINGS")
                .map(|v| v != "off")
                .unwrap_or(true),
            state_dir: state_dir(),
        }
    }

    pub fn signals_dir(&self) -> PathBuf {
        ctx_guard_common::state_dir().join("signals")
    }
}

/// The ceiling is read late, and a bad value stops the hook silently, like the Python `int()` call.
pub fn growth_ceiling() -> Option<i64> {
    let raw = env::var("IDLE_COMPACT_CEILING").unwrap_or_else(|_| DEFAULT_CEILING.to_string());
    parse_python_int(&raw)
}

pub struct Budget {
    started: Instant,
    limit_ms: i64,
}

impl Budget {
    pub fn start(limit_ms: i64) -> Budget {
        Budget {
            started: Instant::now(),
            limit_ms,
        }
    }

    pub fn exhausted(&self) -> bool {
        self.limit_ms as f64 - self.started.elapsed().as_secs_f64() * 1000.0 <= 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::parse_python_int;

    #[test]
    fn plain_and_padded_numbers_parse() {
        assert_eq!(parse_python_int(" 42 "), Some(42));
        assert_eq!(parse_python_int("-7"), Some(-7));
        assert_eq!(parse_python_int("1_000"), Some(1000));
    }

    #[test]
    fn junk_does_not_parse() {
        assert_eq!(parse_python_int(""), None);
        assert_eq!(parse_python_int("1__0"), None);
        assert_eq!(parse_python_int("_1"), None);
        assert_eq!(parse_python_int("1.5"), None);
        assert_eq!(parse_python_int("abc"), None);
    }
}
