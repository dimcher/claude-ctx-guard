//! Thresholds, waits and the environment switches that tune the decision.
use crate::log::log;
use crate::pyfmt::{is_space, py_int, R};
use crate::transcript::uses_long_cache;
use ctx_guard_common::compact_points::learned_trigger;
use ctx_guard_common::config::{resolve, ConfigValue, Source};
use serde_json::json;
use std::env;

pub const CEILING_MARGIN_TOKENS: i64 = 20000;
pub const DEFAULT_MIN_GAIN: i64 = 40000;
pub const AUTOCOMPACT_BUFFER_TOKENS: i64 = 32000;
pub const LONG_CACHE_WAIT_SECONDS: i64 = 3000;
pub const MAX_WAIT_MULTIPLIER: i64 = 2;

fn resolved(key: &str, fallback: ConfigValue) -> (ConfigValue, Source) {
    resolve(key).unwrap_or((fallback, Source::Default))
}

pub fn threshold_with_source() -> (i64, Source) {
    let (value, source) = resolved("idle_compact_tokens", ConfigValue::Int(60000));
    (value.as_i64(), source)
}

pub fn ceiling() -> i64 {
    resolved("idle_compact_ceiling", ConfigValue::Int(120000))
        .0
        .as_i64()
}

pub fn cache_ratio_skip() -> f64 {
    resolved("idle_compact_cache_ratio", ConfigValue::Float(0.85))
        .0
        .as_f64()
}

pub fn wait_with_source() -> (i64, Source) {
    let (value, source) = resolved("idle_compact_wait", ConfigValue::Int(300));
    (value.as_i64(), source)
}

pub fn wait_seconds() -> i64 {
    wait_with_source().0
}

pub fn min_gain() -> i64 {
    env::var("IDLE_COMPACT_MIN_GAIN")
        .ok()
        .and_then(|raw| py_int(&raw))
        .unwrap_or(DEFAULT_MIN_GAIN)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CacheWaitMode {
    Off,
    Log,
    On,
}

fn parse_cache_wait_mode(raw: &str) -> CacheWaitMode {
    match raw.trim_matches(is_space).to_lowercase().as_str() {
        "off" => CacheWaitMode::Off,
        "on" => CacheWaitMode::On,
        _ => CacheWaitMode::Log,
    }
}

pub fn cache_wait_mode() -> CacheWaitMode {
    env::var("IDLE_COMPACT_CACHE_WAIT")
        .map_or(CacheWaitMode::Log, |raw| parse_cache_wait_mode(&raw))
}

fn window_compact_point() -> Option<i64> {
    let window = env::var("CLAUDE_CODE_AUTO_COMPACT_WINDOW")
        .ok()
        .and_then(|raw| py_int(&raw))?;
    (window > 2 * AUTOCOMPACT_BUFFER_TOKENS).then_some(window - AUTOCOMPACT_BUFFER_TOKENS)
}

fn autocompact_trigger() -> Option<i64> {
    learned_trigger()
        .filter(|point| *point != 0)
        .or_else(window_compact_point)
}

/// The ceiling sits at least a margin above the threshold.
///
/// A learned or window compact point never lowers it: a trigger measured on short sessions must not collapse
/// the safety net of long ones. The result is max(configured, threshold + margin), so idle-compact can lose
/// the race to Claude Code's own compact when the configured ceiling is above that point.
pub fn effective_ceiling(threshold: i64, ceiling: i64) -> i64 {
    let raised = ceiling.max(threshold + CEILING_MARGIN_TOKENS);
    if let Some(trigger) = autocompact_trigger() {
        log_unused_trigger(trigger, raised, threshold, ceiling);
    }
    raised
}

/// With IDLE_COMPACT_DEBUG set, log a compact point that would have lowered the ceiling.
fn log_unused_trigger(trigger: i64, raised: i64, threshold: i64, ceiling: i64) {
    let capped = trigger - CEILING_MARGIN_TOKENS;
    if capped < raised && debug_on() {
        log(json!({
            "result": "ceiling-floor-applied",
            "trigger": trigger,
            "capped_would_be": capped,
            "floor_value": raised,
            "threshold": threshold,
            "configured_ceiling": ceiling,
        }));
    }
}

fn debug_on() -> bool {
    env::var_os("IDLE_COMPACT_DEBUG").is_some_and(|value| !value.is_empty())
}

fn cache_wait_applies(path: Option<&str>) -> R<bool> {
    let (_, source) = wait_with_source();
    match path {
        Some(path) if source == Source::Default && !path.is_empty() => uses_long_cache(path),
        _ => Ok(false),
    }
}

/// `(seconds, follows_cache)`; the cache-timed wait only applies with IDLE_COMPACT_CACHE_WAIT=on.
pub fn session_wait_seconds(path: Option<&str>) -> R<(i64, bool)> {
    let (seconds, _) = wait_with_source();
    if cache_wait_mode() == CacheWaitMode::On && cache_wait_applies(path)? {
        return Ok((LONG_CACHE_WAIT_SECONDS, true));
    }
    Ok((seconds, false))
}

pub fn log_cache_wait_candidate(path: Option<&str>, wait: i64) -> R<()> {
    if cache_wait_mode() == CacheWaitMode::Log && cache_wait_applies(path)? {
        log(
            json!({"result": "cache-wait-candidate", "wait": wait, "would_wait": LONG_CACHE_WAIT_SECONDS}),
        );
    }
    Ok(())
}

pub fn longest_wait_seconds() -> i64 {
    let longest = if cache_wait_mode() == CacheWaitMode::On {
        LONG_CACHE_WAIT_SECONDS
    } else {
        0
    };
    wait_seconds().max(longest) * (1 + MAX_WAIT_MULTIPLIER)
}

pub fn claim_wait_seconds(path: &str) -> R<i64> {
    let (seconds, follows_cache) = session_wait_seconds(Some(path))?;
    Ok(if follows_cache {
        seconds
    } else {
        seconds * (1 + MAX_WAIT_MULTIPLIER)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_wait_mode_defaults_to_log_for_unknown_text() {
        assert_eq!(parse_cache_wait_mode("maybe"), CacheWaitMode::Log);
        assert_eq!(parse_cache_wait_mode(" ON "), CacheWaitMode::On);
        assert_eq!(parse_cache_wait_mode("Off"), CacheWaitMode::Off);
    }
}
