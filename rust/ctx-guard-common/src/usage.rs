use crate::is_truthy;
use serde_json::{Map, Value};

pub type Entry = Map<String, Value>;

const USAGE_KEYS: [&str; 3] = [
    "input_tokens",
    "cache_creation_input_tokens",
    "cache_read_input_tokens",
];
const SYNTHETIC_MODEL: &str = "<synthetic>";

/// A count that is not a number reads as 0 and a float is cut toward zero, as in
/// hooks/ctx_guard_transcript.py.
pub fn token_count(mapping: &Entry, key: &str) -> i64 {
    match mapping.get(key) {
        Some(Value::Number(number)) => number
            .as_i64()
            .unwrap_or_else(|| number.as_f64().unwrap_or(0.0) as i64),
        _ => 0,
    }
}

pub fn context_size(usage: &Entry) -> i64 {
    USAGE_KEYS.iter().fold(0i64, |total, key| {
        total.saturating_add(token_count(usage, key))
    })
}

fn object_at<'a>(map: &'a Entry, key: &str) -> Option<&'a Entry> {
    map.get(key).and_then(Value::as_object)
}

/// A sidechain line belongs to a subagent's context, and a `<synthetic>` message is written by
/// Claude Code itself with all-zero usage, so neither is the main thread's context size.
fn is_main_thread_call(entry: &Entry, message: &Entry) -> bool {
    let synthetic = message.get("model").and_then(Value::as_str) == Some(SYNTHETIC_MODEL);
    !entry.get("isSidechain").is_some_and(is_truthy) && !synthetic
}

pub fn main_thread_usage(entry: &Entry) -> Option<&Entry> {
    let message = object_at(entry, "message")?;
    let usage = object_at(message, "usage").filter(|usage| !usage.is_empty())?;
    is_main_thread_call(entry, message).then_some(usage)
}

/// Context size of a main-thread call; `None` for any other line or a zero total.
pub fn usage_total(entry: &Entry) -> Option<i64> {
    let total = context_size(main_thread_usage(entry)?);
    (total != 0).then_some(total)
}

pub fn cache_hit_ratio(entry: &Entry) -> f64 {
    let Some(usage) = main_thread_usage(entry) else {
        return 0.0;
    };
    let total = context_size(usage);
    if total == 0 {
        return 0.0;
    }
    token_count(usage, "cache_read_input_tokens") as f64 / total as f64
}

/// (1-hour writes, 5-minute writes) from the call's `cache_creation` block.
pub fn cache_creation_counts(entry: &Entry) -> (i64, i64) {
    let creation = object_at(entry, "message")
        .and_then(|message| object_at(message, "usage"))
        .and_then(|usage| object_at(usage, "cache_creation"));
    let pick = |key: &str| creation.map_or(0, |found| token_count(found, key));
    (
        pick("ephemeral_1h_input_tokens"),
        pick("ephemeral_5m_input_tokens"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(value: Value) -> Entry {
        value.as_object().cloned().unwrap_or_default()
    }

    fn call(usage: Value) -> Entry {
        entry(json!({"type": "assistant", "message": {"model": "claude", "usage": usage}}))
    }

    #[test]
    fn total_adds_input_cache_read_and_cache_write() {
        let line = call(json!({"input_tokens": 1, "cache_read_input_tokens": 20,
                               "cache_creation_input_tokens": 300}));
        assert_eq!(usage_total(&line), Some(321));
    }

    #[test]
    fn sidechain_synthetic_empty_and_zero_lines_are_not_calls() {
        let mut side = call(json!({"input_tokens": 5}));
        side.insert("isSidechain".into(), json!(true));
        let synthetic =
            entry(json!({"message": {"model": "<synthetic>", "usage": {"input_tokens": 5}}}));
        assert_eq!(usage_total(&side), None);
        assert_eq!(usage_total(&synthetic), None);
        assert_eq!(usage_total(&call(json!({}))), None);
        assert_eq!(usage_total(&call(json!({"input_tokens": 0}))), None);
        assert_eq!(usage_total(&entry(json!({"message": [1]}))), None);
    }

    #[test]
    fn odd_counts_read_as_zero_and_floats_are_cut() {
        let line = call(json!({"input_tokens": null, "cache_read_input_tokens": "7",
                               "cache_creation_input_tokens": 9.9}));
        assert_eq!(usage_total(&line), Some(9));
    }

    #[test]
    fn huge_counts_saturate_instead_of_overflowing() {
        let line = call(json!({"input_tokens": i64::MAX, "cache_read_input_tokens": i64::MAX}));
        assert_eq!(usage_total(&line), Some(i64::MAX));
    }

    #[test]
    fn cache_ratio_is_the_read_share() {
        let line = call(
            json!({"input_tokens": 10, "cache_creation_input_tokens": 10,
                               "cache_read_input_tokens": 80}),
        );
        assert_eq!(cache_hit_ratio(&line), 0.8);
        assert_eq!(cache_hit_ratio(&call(json!({"input_tokens": 0}))), 0.0);
    }

    #[test]
    fn cache_creation_reads_both_ttl_counters() {
        let line = call(json!({"cache_creation": {"ephemeral_1h_input_tokens": 7,
                                                  "ephemeral_5m_input_tokens": null}}));
        assert_eq!(cache_creation_counts(&line), (7, 0));
    }
}
