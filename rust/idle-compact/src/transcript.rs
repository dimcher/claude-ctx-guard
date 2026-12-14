//! Reads the tail of the session transcript and derives token totals and cache figures from it.
use crate::pyfmt::{io_text, truthy, R};
use serde_json::{Map, Value};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::sync::OnceLock;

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
    ctx_guard_common::decode_ignoring_errors(raw)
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
    is_compact_boundary(entry)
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

fn is_compact_boundary(entry: &Entry) -> bool {
    entry.get("type").and_then(Value::as_str) == Some("system")
        && entry.get("subtype").and_then(Value::as_str) == Some("compact_boundary")
}

fn boundary_post_tokens(entry: &Entry) -> i64 {
    object_at(entry, "compactMetadata")
        .and_then(|m| m.get("postTokens"))
        .and_then(Value::as_i64)
        .filter(|n| *n > 0)
        .unwrap_or(0)
}

/// Context size right after the last compact: the first usage after it, else the boundary's postTokens.
pub fn post_compact_tokens(path: &str) -> R<i64> {
    for line in read_tail_lines(path)?.iter().rev() {
        let Some(entry) = parse_entry(line) else {
            continue;
        };
        if let Some(total) = usage_total(&entry) {
            return Ok(total);
        }
        if is_compact_boundary(&entry) {
            return Ok(boundary_post_tokens(&entry));
        }
    }
    Ok(0)
}

/// First usage after the last compact in the whole file, or the file's first usage when there is none.
///
/// A compact is a compact_boundary line followed (attachments aside) by an isCompactSummary line; no usage
/// sits between the two, so the last marker of either kind is where the new context begins.
pub fn session_base_tokens(path: &str) -> R<i64> {
    let offset = last_marker_end(path).map_err(|error| io_text(&error, path))?;
    let usage = first_usage_after(path, offset).map_err(|error| io_text(&error, path))?;
    Ok(usage.unwrap_or(0))
}

fn marker_needles() -> &'static regex::bytes::Regex {
    static NEEDLES: OnceLock<regex::bytes::Regex> = OnceLock::new();
    NEEDLES.get_or_init(|| {
        regex::bytes::Regex::new("compact_boundary|isCompactSummary").expect("valid pattern")
    })
}

fn line_bounds(data: &[u8], at: usize) -> (usize, usize) {
    let line_start = data[..at]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |index| index + 1);
    let line_end = data[at..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(data.len(), |index| at + index + 1);
    (line_start, line_end)
}

fn marker_line_end(data: &[u8], line_start: usize, line_end: usize, base: u64) -> Option<u64> {
    let entry = parse_entry(&decode_ignoring_errors(&data[line_start..line_end]))?;
    is_compact_marker(&entry).then_some(base + line_end as u64)
}

fn last_marker_in_chunk(data: &[u8], first_complete: usize, base: u64) -> Option<u64> {
    let positions: Vec<usize> = marker_needles()
        .find_iter(data)
        .map(|found| found.start())
        .filter(|at| *at >= first_complete)
        .collect();
    let mut parsed_from = usize::MAX;
    for at in positions.into_iter().rev() {
        if at >= parsed_from {
            continue;
        }
        let (line_start, line_end) = line_bounds(data, at);
        parsed_from = line_start;
        if let Some(found) = marker_line_end(data, line_start, line_end, base) {
            return Some(found);
        }
    }
    None
}

fn first_complete_line(data: &[u8], start: u64) -> Option<usize> {
    if start == 0 {
        return Some(0);
    }
    let searchable = &data[..data.len().saturating_sub(1)];
    searchable
        .iter()
        .position(|byte| *byte == b'\n')
        .map(|index| index + 1)
}

fn read_range(file: &mut File, start: u64, end: u64) -> std::io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(start))?;
    let mut data = vec![0; (end - start) as usize];
    file.read_exact(&mut data)?;
    Ok(data)
}

/// Offset just past the last compact marker line anywhere in the file, 0 when it has none. Walks back from
/// the end one chunk at a time, so a recent marker costs one chunk and memory stays bounded.
fn last_marker_end(path: &str) -> std::io::Result<u64> {
    last_marker_end_in_chunks(path, TAIL_BYTES)
}

fn last_marker_end_in_chunks(path: &str, chunk: u64) -> std::io::Result<u64> {
    let mut file = File::open(path)?;
    let mut end = file.seek(SeekFrom::End(0))?;
    let mut width = chunk;
    while end > 0 {
        let start = end.saturating_sub(width);
        let data = read_range(&mut file, start, end)?;
        let Some(first) = first_complete_line(&data, start) else {
            width *= 2;
            continue;
        };
        if let Some(found) = last_marker_in_chunk(&data, first, start) {
            return Ok(found);
        }
        end = start + first as u64;
        width = chunk;
    }
    Ok(0)
}

fn first_usage_after(path: &str, offset: u64) -> std::io::Result<Option<i64>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    for raw in BufReader::new(file).split(b'\n') {
        let raw = raw?;
        let total =
            parse_entry(&decode_ignoring_errors(&raw)).and_then(|entry| usage_total(&entry));
        if total.is_some() {
            return Ok(total);
        }
    }
    Ok(None)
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

    fn transcript_with(name: &str, lines: &[Value]) -> String {
        let path = std::env::temp_dir().join(format!(
            "idle-compact-base-{}-{}.jsonl",
            std::process::id(),
            name
        ));
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(&path, text).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn usage_line(tokens: i64) -> Value {
        json!({"type": "assistant", "message": {"usage": {"input_tokens": tokens}}})
    }

    fn marker_lines() -> Vec<Value> {
        vec![
            usage_line(50000),
            json!({"type": "system", "subtype": "compact_boundary"}),
            json!({"type": "attachment"}),
            json!({"type": "user", "isCompactSummary": true}),
            usage_line(20000),
        ]
    }

    #[test]
    fn base_is_the_usage_after_the_last_compact_pair() {
        let mut lines = marker_lines();
        lines.push(json!({"type": "ai-title", "title": "y".repeat(5000)}));
        lines.push(usage_line(90000));
        let path = transcript_with("pair", &lines);
        assert_eq!(session_base_tokens(&path), Ok(20000));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_line_longer_than_one_chunk_does_not_stall_the_scan() {
        let mut lines = marker_lines();
        lines.push(json!({"type": "ai-title", "title": "y".repeat(5000)}));
        lines.push(usage_line(90000));
        let path = transcript_with("long-line", &lines);
        let end = last_marker_end_in_chunks(&path, 700).unwrap();
        let whole = last_marker_end(&path).unwrap();
        assert_eq!(end, whole);
        assert!(end > 0);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn no_marker_means_the_first_usage_of_the_file() {
        let path = transcript_with(
            "no-marker",
            &[usage_line(20000), usage_line(90000), json!({"a": 1})],
        );
        assert_eq!(session_base_tokens(&path), Ok(20000));
        assert_eq!(last_marker_end(&path).unwrap(), 0);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn marker_words_in_ordinary_text_are_not_markers() {
        let text =
            json!({"type": "user", "message": {"content": "compact_boundary isCompactSummary"}});
        let path = transcript_with(
            "words",
            &[
                usage_line(20000),
                text,
                usage_line(30000),
                json!(1),
                json!(2),
            ],
        );
        assert_eq!(session_base_tokens(&path), Ok(20000));
        std::fs::remove_file(path).unwrap();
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

    fn boundary_with_post(post: i64) -> Value {
        json!({"type": "system", "subtype": "compact_boundary",
               "compactMetadata": {"trigger": "manual", "preTokens": 180000, "postTokens": post}})
    }

    #[test]
    fn post_compact_tokens_reads_the_boundary_when_no_turn_followed() {
        let lines = vec![
            usage_line(180000),
            boundary_with_post(31000),
            json!({"type": "user", "isCompactSummary": true}),
        ];
        let path = transcript_with("post-boundary", &lines);
        assert_eq!(post_compact_tokens(&path), Ok(31000));
        assert_eq!(context_tokens(&path), Ok(0));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn post_compact_tokens_prefers_the_first_turn_after_the_compact() {
        let lines = vec![
            usage_line(180000),
            boundary_with_post(31000),
            usage_line(33000),
        ];
        let path = transcript_with("post-usage", &lines);
        assert_eq!(post_compact_tokens(&path), Ok(33000));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn post_compact_tokens_is_zero_for_a_boundary_without_metadata() {
        let lines = vec![
            usage_line(180000),
            json!({"type": "system", "subtype": "compact_boundary"}),
        ];
        let path = transcript_with("post-none", &lines);
        assert_eq!(post_compact_tokens(&path), Ok(0));
        std::fs::remove_file(path).unwrap();
    }
}
