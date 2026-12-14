//! Mode switches and the harness output limit, read from the environment like the Python hook.
use std::env;

const DEFAULT_HARNESS_LIMIT: i128 = 30000;

#[derive(PartialEq, Clone, Copy)]
pub enum Mode {
    Off,
    Log,
    Trim,
}

fn env_text(name: &str) -> Option<String> {
    env::var_os(name).map(|value| value.to_string_lossy().into_owned())
}

fn is_python_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

pub fn python_strip(text: &str) -> &str {
    text.trim_matches(is_python_space)
}

pub fn mode() -> Mode {
    let guard = env_text("CONTEXT_GUARD").unwrap_or_default();
    if python_strip(&guard).to_lowercase() == "off" {
        return Mode::Off;
    }
    let value = env_text("BASH_BUDGET").unwrap_or_else(|| "trim".to_string());
    match python_strip(&value).to_lowercase().as_str() {
        "off" => Mode::Off,
        "log" => Mode::Log,
        _ => Mode::Trim,
    }
}

fn digits_with_underscores(digits: &str) -> Option<String> {
    let valid = !digits.is_empty()
        && !digits.starts_with('_')
        && !digits.ends_with('_')
        && !digits.contains("__")
        && digits.chars().all(|c| c.is_ascii_digit() || c == '_');
    valid.then(|| digits.replace('_', ""))
}

fn saturating_value(digits: &str) -> i128 {
    digits.chars().fold(0i128, |total, c| {
        total
            .saturating_mul(10)
            .saturating_add(c.to_digit(10).unwrap_or(0) as i128)
    })
}

/// Python's `int(text)` for a decimal string: sign, underscores between digits, huge values saturate.
fn parse_python_int(text: &str) -> Option<i128> {
    let stripped = python_strip(text);
    let (negative, body) = match stripped.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, stripped.strip_prefix('+').unwrap_or(stripped)),
    };
    let magnitude = saturating_value(&digits_with_underscores(body)?);
    Some(if negative { -magnitude } else { magnitude })
}

/// BASH_MAX_OUTPUT_LENGTH; empty, unset or not a number means 30000.
pub fn harness_limit() -> i128 {
    env_text("BASH_MAX_OUTPUT_LENGTH")
        .and_then(|value| parse_python_int(&value))
        .unwrap_or(DEFAULT_HARNESS_LIMIT)
}

pub fn wants_log_only(mode: Mode) -> bool {
    mode == Mode::Log || env::args().skip(1).any(|arg| arg == "--log")
}
