//! Reads the tail of the session transcript and derives token totals and cache figures from it.
use crate::pyfmt::{io_text, truthy, R};
use serde_json::{Map, Value};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

pub const TAIL_BYTES: u64 = 2_000_000;
const CACHE_TTL_SCAN_USAGES: usize = 20;

pub type Entry = Map<String, Value>;

fn tail_bytes(path: &str) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let size = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(size.saturating_sub(TAIL_BYTES)))?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    Ok(data)
}

pub fn decode_ignoring_errors(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw).replace('\u{FFFD}', "")
}

pub fn read_tail_lines(path: &str) -> R<Vec<String>> {
    let data = tail_bytes(path).map_err(|error| io_text(&error, path))?;
    Ok(data
        .split(|byte| *byte == b'\n')
        .filter(|raw| !raw.is_empty())
        .map(decode_ignoring_errors)
        .collect())
}

pub fn parse_entry(line: &str) -> Option<Entry> {
    match ctx_guard_common::parse_lenient(line) {
        Some(Value::Object(entry)) => Some(entry),
        _ => None,
    }
}

fn object_at<'a>(map: &'a Entry, key: &str) -> Option<&'a Entry> {
    map.get(key).and_then(Value::as_object)
}

fn flag(entry: &Entry, key: &str) -> bool {
    entry.get(key).is_some_and(truthy)
}

pub fn is_compact_marker(entry: &Entry) -> bool {
    if flag(entry, "isCompactSummary") {
        return true;
    }
    entry.get("type").and_then(Value::as_str) == Some("system")
        && entry.get("subtype").and_then(Value::as_str) == Some("compact_boundary")
}

fn main_thread_usage(entry: &Entry) -> Option<&Entry> {
    let message = object_at(entry, "message");
    let usage = message
        .and_then(|m| object_at(m, "usage"))
        .filter(|u| !u.is_empty())?;
    let synthetic =
        message.and_then(|m| m.get("model")).and_then(Value::as_str) == Some("<synthetic>");
    if flag(entry, "isSidechain") || synthetic {
        return None;
    }
    Some(usage)
}

fn count(usage: &Entry, key: &str) -> i64 {
    match usage.get(key) {
        Some(Value::Number(number)) => number
            .as_i64()
            .unwrap_or_else(|| number.as_f64().unwrap_or(0.0) as i64),
        _ => 0,
    }
}

fn input_total(usage: &Entry) -> i64 {
    count(usage, "input_tokens")
        + count(usage, "cache_creation_input_tokens")
        + count(usage, "cache_read_input_tokens")
}

pub fn usage_total(entry: &Entry) -> Option<i64> {
    let total = input_total(main_thread_usage(entry)?);
    (total != 0).then_some(total)
}

pub fn cache_hit_ratio(entry: &Entry) -> f64 {
    let Some(usage) = main_thread_usage(entry) else {
        return 0.0;
    };
    let total = input_total(usage);
    if total == 0 {
        return 0.0;
    }
    count(usage, "cache_read_input_tokens") as f64 / total as f64
}

struct CacheWrites {
    long: i64,
    short: i64,
}

fn cache_writes(entry: &Entry) -> CacheWrites {
    let creation = object_at(entry, "message")
        .and_then(|m| object_at(m, "usage"))
        .and_then(|u| object_at(u, "cache_creation"));
    let pick = |key: &str| creation.map_or(0, |c| count(c, key));
    CacheWrites {
        long: pick("ephemeral_1h_input_tokens"),
        short: pick("ephemeral_5m_input_tokens"),
    }
}

pub fn uses_long_cache(path: &str) -> R<bool> {
    let (mut long, mut short, mut seen) = (0, 0, 0);
    for line in read_tail_lines(path)?.iter().rev() {
        let Some(entry) = parse_entry(line) else {
            continue;
        };
        if usage_total(&entry).is_none() {
            continue;
        }
        if is_compact_marker(&entry) {
            break;
        }
        let writes = cache_writes(&entry);
        long += writes.long;
        short += writes.short;
        seen += 1;
        if seen >= CACHE_TTL_SCAN_USAGES {
            break;
        }
    }
    Ok(long > 0 && short == 0)
}

pub fn context_tokens(path: &str) -> R<i64> {
    for line in read_tail_lines(path)?.iter().rev() {
        let Some(entry) = parse_entry(line) else {
            continue;
        };
        if is_compact_marker(&entry) {
            return Ok(0);
        }
        if let Some(total) = usage_total(&entry) {
            return Ok(total);
        }
    }
    Ok(0)
}

pub fn session_base_tokens(path: &str) -> R<i64> {
    let mut base: Option<i64> = None;
    for line in read_tail_lines(path)? {
        let Some(entry) = parse_entry(&line) else {
            continue;
        };
        if is_compact_marker(&entry) {
            base = None;
            continue;
        }
        if base.is_none() {
            base = usage_total(&entry);
        }
    }
    Ok(base.unwrap_or(0))
}

pub fn latest_cache_ratio(path: &str) -> R<f64> {
    for line in read_tail_lines(path)?.iter().rev() {
        let Some(entry) = parse_entry(line) else {
            continue;
        };
        if is_compact_marker(&entry) {
            return Ok(0.0);
        }
        let ratio = cache_hit_ratio(&entry);
        if ratio > 0.0 {
            return Ok(ratio);
        }
    }
    Ok(0.0)
}

pub fn count_post_boundary_turns(path: &str) -> R<(i64, bool)> {
    let (mut turns, mut boundary_found) = (0, false);
    for line in read_tail_lines(path)? {
        let Some(entry) = parse_entry(&line) else {
            continue;
        };
        if is_compact_marker(&entry) {
            boundary_found = true;
            turns = 0;
        } else if boundary_found && usage_total(&entry).is_some() {
            turns += 1;
        }
    }
    Ok((turns, boundary_found))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(value: Value) -> Entry {
        value.as_object().cloned().unwrap_or_default()
    }

    fn usage(input: i64, create: i64, read: i64) -> Entry {
        entry(json!({"message": {"usage": {
            "input_tokens": input, "cache_creation_input_tokens": create, "cache_read_input_tokens": read}}}))
    }

    #[test]
    fn usage_total_sums_the_three_counters() {
        assert_eq!(usage_total(&usage(1, 2, 3)), Some(6));
    }

    #[test]
    fn usage_total_is_none_for_zero_sidechain_and_synthetic() {
        assert_eq!(usage_total(&usage(0, 0, 0)), None);
        let mut side = usage(5, 0, 0);
        side.insert("isSidechain".into(), json!(true));
        assert_eq!(usage_total(&side), None);
        let synthetic =
            entry(json!({"message": {"model": "<synthetic>", "usage": {"input_tokens": 5}}}));
        assert_eq!(usage_total(&synthetic), None);
    }

    #[test]
    fn cache_hit_ratio_is_read_share_of_total() {
        assert_eq!(cache_hit_ratio(&usage(10, 10, 80)), 0.8);
        assert_eq!(cache_hit_ratio(&usage(0, 0, 0)), 0.0);
    }

    #[test]
    fn compact_marker_by_summary_flag_or_boundary() {
        assert!(is_compact_marker(&entry(json!({"isCompactSummary": true}))));
        assert!(is_compact_marker(&entry(
            json!({"type": "system", "subtype": "compact_boundary"})
        )));
        assert!(!is_compact_marker(&entry(
            json!({"type": "system", "subtype": "other"})
        )));
    }

    #[test]
    fn cache_writes_read_both_ttl_counters() {
        let e = entry(json!({"message": {"usage": {"cache_creation": {
            "ephemeral_1h_input_tokens": 7, "ephemeral_5m_input_tokens": null}}}}));
        let writes = cache_writes(&e);
        assert_eq!((writes.long, writes.short), (7, 0));
    }

    #[test]
    fn missing_file_reports_python_style_error() {
        let error = context_tokens("/nonexistent/idle-compact-test.jsonl").unwrap_err();
        assert_eq!(
            error,
            "[Errno 2] No such file or directory: '/nonexistent/idle-compact-test.jsonl'"
        );
    }
}
