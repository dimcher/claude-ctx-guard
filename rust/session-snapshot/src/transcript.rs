//! Reads the tail of the transcript and finds the latest main-thread context size.
use ctx_guard_common::usage::{usage_total, Entry};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

pub const TAIL_BYTES: u64 = 2_000_000;

fn read_tail_bytes(path: &Path) -> io::Result<(Vec<u8>, bool)> {
    let size = fs::metadata(path)?.len();
    let start = size.saturating_sub(TAIL_BYTES);
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(start))?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    Ok((data, start > 0))
}

fn without_cut_first_line(data: &[u8]) -> &[u8] {
    match data.iter().position(|byte| *byte == b'\n') {
        Some(newline) => &data[newline + 1..],
        None => data,
    }
}

fn is_blank(raw: &[u8]) -> bool {
    raw.iter()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c))
}

fn tail_lines(path: &Path) -> Vec<String> {
    let Ok((data, cut)) = read_tail_bytes(path) else {
        return Vec::new();
    };
    let data = if cut {
        without_cut_first_line(&data)
    } else {
        &data[..]
    };
    data.split(|byte| *byte == b'\n')
        .filter(|raw| !is_blank(raw))
        .map(|raw| String::from_utf8_lossy(raw).into_owned())
        .collect()
}

fn parse_entry(line: &str) -> Option<Entry> {
    match ctx_guard_common::parse_lenient(line) {
        Some(Value::Object(entry)) => Some(entry),
        _ => None,
    }
}

fn is_truthy(entry: &Entry, key: &str) -> bool {
    entry.get(key).is_some_and(ctx_guard_common::is_truthy)
}

fn is_compact_marker(entry: &Entry) -> bool {
    if is_truthy(entry, "isCompactSummary") {
        return true;
    }
    entry.get("type").and_then(Value::as_str) == Some("system")
        && entry.get("subtype").and_then(Value::as_str) == Some("compact_boundary")
}

/// Context size of the latest main-thread call, or 0 when a compact came after it.
pub fn context_tokens(path: &Path) -> i64 {
    for line in tail_lines(path).iter().rev() {
        let Some(entry) = parse_entry(line) else {
            continue;
        };
        if is_compact_marker(&entry) {
            return 0;
        }
        if let Some(total) = usage_total(&entry) {
            return total;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens_of(text: &str) -> i64 {
        let dir = std::env::temp_dir().join(format!("snap-tail-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("t-{}.jsonl", text.len()));
        fs::write(&path, text).unwrap();
        let tokens = context_tokens(&path);
        let _ = fs::remove_file(&path);
        tokens
    }

    const CALL: &str = r#"{"message":{"usage":{"input_tokens":5,"cache_read_input_tokens":7}}}"#;
    const COMPACT: &str = r#"{"type":"system","subtype":"compact_boundary"}"#;

    #[test]
    fn latest_call_wins() {
        assert_eq!(tokens_of(&format!("{CALL}\nnot json\n\n")), 12);
    }

    #[test]
    fn a_compact_after_the_call_gives_zero() {
        assert_eq!(tokens_of(&format!("{CALL}\n{COMPACT}\n")), 0);
    }

    #[test]
    fn a_missing_file_gives_zero() {
        assert_eq!(context_tokens(Path::new("/no/such/transcript")), 0);
    }
}
