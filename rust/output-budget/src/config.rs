//! Environment settings for the hook, read the way the Python hook reads them.
use ctx_guard_common::hookenv::context_guard_off;
use ctx_guard_common::pyint::py_strip;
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

fn head_bytes() -> u64 {
    env_int("OUTPUT_BUDGET_HEAD", DEFAULT_HEAD)
}

/// `OUTPUT_BUDGET_TAIL`, where 0 is allowed and means head only.
fn tail_bytes() -> u64 {
    if py_strip(&env_raw("OUTPUT_BUDGET_TAIL")) == "0" {
        return 0;
    }
    env_int("OUTPUT_BUDGET_TAIL", DEFAULT_TAIL)
}

/// Head and tail bytes to show, scaled down together when they would show more than `budget`.
pub fn shown_bytes(budget: u64) -> (u64, u64) {
    scale_to_budget(head_bytes(), tail_bytes(), budget)
}

fn scale_to_budget(head: u64, tail: u64, budget: u64) -> (u64, u64) {
    let wanted = head as u128 + tail as u128;
    if wanted <= budget as u128 {
        return (head, tail);
    }
    let scaled_head = (budget as u128 * head as u128 / wanted) as u64;
    (scaled_head, budget - scaled_head)
}

pub fn mode() -> Mode {
    if context_guard_off() {
        return Mode::Off;
    }
    let value = env::var("OUTPUT_BUDGET").unwrap_or_else(|_| "trim".to_string());
    match py_strip(&value).to_lowercase().as_str() {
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
    match python_int(py_strip(&env_raw(name))) {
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

#[cfg(test)]
mod tests {
    use super::scale_to_budget;

    #[test]
    fn head_and_tail_that_fit_are_kept() {
        assert_eq!(scale_to_budget(6000, 2000, 20000), (6000, 2000));
        assert_eq!(scale_to_budget(6000, 2000, 8000), (6000, 2000));
    }

    #[test]
    fn head_and_tail_over_the_budget_shrink_together() {
        assert_eq!(scale_to_budget(6000, 2000, 4000), (3000, 1000));
        assert_eq!(scale_to_budget(6000, 0, 1000), (1000, 0));
    }

    #[test]
    fn huge_values_do_not_overflow() {
        assert_eq!(scale_to_budget(u64::MAX, u64::MAX, 10), (5, 5));
    }
}
