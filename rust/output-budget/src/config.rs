//! Environment settings for the hook, read the way the Python hook reads them.
use std::env;

const DEFAULT_BUDGET: u64 = 20000;
const DEFAULT_HEAD: u64 = 6000;
const DEFAULT_TAIL: u64 = 2000;

#[derive(PartialEq, Clone, Copy)]
pub enum Mode {
    Off,
    Log,
    Trim,
}

pub fn budget_bytes() -> u64 {
    env_int("OUTPUT_BUDGET_BYTES", DEFAULT_BUDGET)
}

pub fn head_bytes() -> u64 {
    env_int("OUTPUT_BUDGET_HEAD", DEFAULT_HEAD)
}

/// `OUTPUT_BUDGET_TAIL`, where 0 is allowed and means head only.
pub fn tail_bytes() -> u64 {
    if env_raw("OUTPUT_BUDGET_TAIL").trim() == "0" {
        return 0;
    }
    env_int("OUTPUT_BUDGET_TAIL", DEFAULT_TAIL)
}

pub fn mode() -> Mode {
    if env_raw("CONTEXT_GUARD").trim().to_lowercase() == "off" {
        return Mode::Off;
    }
    let value = env::var("OUTPUT_BUDGET").unwrap_or_else(|_| "trim".to_string());
    match value.trim().to_lowercase().as_str() {
        "off" => Mode::Off,
        "log" => Mode::Log,
        _ => Mode::Trim,
    }
}

pub fn exempt_prefixes() -> Vec<String> {
    env_raw("OUTPUT_BUDGET_EXEMPT")
        .split(',')
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect()
}

fn env_raw(name: &str) -> String {
    env::var(name).unwrap_or_default()
}

fn env_int(name: &str, default: u64) -> u64 {
    match python_int(env_raw(name).trim()) {
        Some(value) if value > 0 => value,
        _ => default,
    }
}

/// Python `int(text)` for decimal text: optional sign, digits with single underscores between them.
/// Negative values come back as 0 and values past u64 are clamped.
fn python_int(text: &str) -> Option<u64> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    if !well_formed_digits(digits) {
        return None;
    }
    if negative {
        return Some(0);
    }
    Some(digits.chars().filter(|c| *c != '_').fold(0u64, add_digit))
}

fn add_digit(total: u64, digit: char) -> u64 {
    let value = digit.to_digit(10).unwrap_or(0) as u64;
    total.saturating_mul(10).saturating_add(value)
}

fn well_formed_digits(digits: &str) -> bool {
    !digits.is_empty()
        && !digits.starts_with('_')
        && !digits.ends_with('_')
        && !digits.contains("__")
        && digits.chars().all(|c| c.is_ascii_digit() || c == '_')
}
