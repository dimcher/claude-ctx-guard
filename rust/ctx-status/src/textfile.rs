//! Reading files the way Python's text mode does: the locale encoding, universal newlines, `readlines`.
use crate::pynum::{Py, Stop};
use crate::pystr::exceeds_digit_limit;
use ctx_guard_common::pyjson::{parse, ParseError, Value};
use ctx_guard_common::textmode::decode_locale;
use std::fs;
use std::path::Path;

pub enum Text {
    Read(String),
    /// `open()` or the read failed with an `OSError`.
    Unreadable,
}

/// A file Python would read as text. Bytes the locale encoding refuses raise
/// `UnicodeDecodeError`, which the hook does not catch.
pub fn read_text(path: &Path) -> Py<Text> {
    match fs::read(path) {
        Err(_) => Ok(Text::Unreadable),
        Ok(bytes) => decode_locale(&bytes).map(Text::Read).ok_or(Stop),
    }
}

/// Python `readlines()` after universal newline translation, without the line ends.
pub fn lines(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < bytes.len() {
        let end = line_end_len(bytes, index);
        if end > 0 {
            out.push(&text[start..index]);
            index += end;
            start = index;
        } else {
            index += 1;
        }
    }
    if start < bytes.len() {
        out.push(&text[start..]);
    }
    out
}

fn line_end_len(bytes: &[u8], index: usize) -> usize {
    match bytes[index] {
        b'\n' => 1,
        b'\r' if bytes.get(index + 1) == Some(&b'\n') => 2,
        b'\r' => 1,
        _ => 0,
    }
}

pub fn translate_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

pub fn last<'a, 'b>(lines: &'a [&'b str], count: usize) -> &'a [&'b str] {
    &lines[lines.len().saturating_sub(count)..]
}

/// Python `json.loads(text)`: `None` for a `ValueError`, `Stop` for the `RecursionError` of
/// nesting too deep.
pub fn parse_json(text: &str) -> Py<Option<Value>> {
    match parse(text) {
        Ok(value) if exceeds_digit_limit(&value) => Ok(None),
        Ok(value) => Ok(Some(value)),
        Err(ParseError::Syntax(_)) => Ok(None),
        Err(ParseError::Depth(_)) => Err(Stop),
    }
}

/// A parsed log line. A line that is JSON but not an object makes Python's `entry.get` raise.
pub fn entry(line: &str) -> Py<Option<Value>> {
    match parse_json(line)? {
        Some(value @ Value::Dict(_)) => Ok(Some(value)),
        Some(_) => Err(Stop),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_split_like_python_universal_newlines() {
        assert_eq!(lines(""), Vec::<&str>::new());
        assert_eq!(lines("a\n"), vec!["a"]);
        assert_eq!(lines("a\nb"), vec!["a", "b"]);
        assert_eq!(lines("a\r\r\nb\rc"), vec!["a", "", "b", "c"]);
        assert_eq!(lines("\n\n"), vec!["", ""]);
    }

    #[test]
    fn json_errors_skip_but_deep_nesting_stops() {
        assert!(matches!(parse_json("{"), Ok(None)));
        assert!(matches!(parse_json(&"[".repeat(20000)), Err(Stop)));
        assert!(matches!(entry("[1]"), Err(Stop)));
        assert!(matches!(entry(" {\"a\": 1} "), Ok(Some(_))));
    }
}
