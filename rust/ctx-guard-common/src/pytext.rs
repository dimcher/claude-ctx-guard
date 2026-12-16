use crate::pyjson::{parse_with, ParseError, ParseOptions, Value, PY_INT_MAX_STR_DIGITS};
use crate::pynum::Crash;
use crate::surrogates::SURROGATE_BASE;
use std::fs;
use std::path::Path;

/// What `open(path).read()` in text mode gives.
pub enum Text {
    Read(String),
    /// `open()` or the read raised `OSError`.
    Unreadable,
    /// The bytes are not UTF-8: `UnicodeDecodeError`, which is a `ValueError`.
    NotUtf8,
}

pub fn read_text(path: &Path) -> Text {
    match fs::read(path) {
        Err(_) => Text::Unreadable,
        Ok(bytes) => String::from_utf8(bytes).map_or(Text::NotUtf8, Text::Read),
    }
}

/// The lines `for line in open(path)` yields, each ending in `\n` after universal newline
/// translation except a last line with no line end.
pub fn lines_with_ends(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < bytes.len() {
        let end = line_end_len(bytes, index);
        if end == 0 {
            index += 1;
            continue;
        }
        out.push(format!("{}\n", &text[start..index]));
        index += end;
        start = index;
    }
    if start < bytes.len() {
        out.push(text[start..].to_string());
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

/// `f.read()` in text mode: `\r\n` and `\r` become `\n`.
pub fn translate_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// How Python's `json.loads` reads text: lone surrogates kept as place-holders, the 4300-digit
/// integer limit, and the default recursion limit.
pub fn json_options() -> ParseOptions {
    ParseOptions {
        surrogate_base: Some(SURROGATE_BASE),
        int_max_str_digits: Some(PY_INT_MAX_STR_DIGITS),
        max_depth: None,
        reject_constants: false,
    }
}

/// `json.loads(text)`: `None` for the `ValueError` callers skip, a crash for the
/// `RecursionError` they do not catch.
pub fn loads(text: &str) -> Result<Option<Value>, Crash> {
    match parse_with(text, json_options()) {
        Ok(parsed) => Ok(Some(parsed.value)),
        Err(ParseError::Syntax(_)) => Ok(None),
        Err(ParseError::Depth(_)) => Err(Crash),
    }
}

/// `json.load(open(path))` for a file that should hold an object, as the tools read their state
/// files: unreadable, undecodable, invalid or non-object content reads as `{}`.
pub fn load_object(path: &Path) -> Result<Vec<(String, Value)>, Crash> {
    let text = match read_text(path) {
        Text::Read(text) => text,
        Text::Unreadable | Text::NotUtf8 => return Ok(Vec::new()),
    };
    match loads(&text)? {
        Some(Value::Dict(pairs)) => Ok(pairs),
        _ => Ok(Vec::new()),
    }
}

/// The dicts among the stripped, non-blank JSON lines of a file, as the tools load their JSONL
/// logs. A line that is not JSON is skipped; bytes that are not UTF-8 raise.
pub fn load_dict_lines(path: &Path) -> Result<Vec<Value>, Crash> {
    let text = match read_text(path) {
        Text::Read(text) => text,
        Text::Unreadable => return Ok(Vec::new()),
        Text::NotUtf8 => return Err(Crash),
    };
    let mut records = Vec::new();
    for line in lines_with_ends(&text) {
        let line = crate::pyobj::strip(&line);
        if line.is_empty() {
            continue;
        }
        if let Some(record @ Value::Dict(_)) = loads(line)? {
            records.push(record);
        }
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_split_on_every_universal_newline() {
        assert_eq!(
            lines_with_ends("a\r\nb\rc\nd"),
            vec!["a\n", "b\n", "c\n", "d"]
        );
        assert!(lines_with_ends("").is_empty());
    }

    #[test]
    fn loads_skips_bad_json_and_raises_on_deep_nesting() {
        assert_eq!(
            loads("{\"a\": 1}"),
            Ok(Some(Value::Dict(vec![(
                "a".into(),
                Value::Int("1".into())
            )])))
        );
        assert_eq!(loads("\u{feff}{}"), Ok(None));
        assert_eq!(loads(&"1".repeat(4301)), Ok(None));
        assert_eq!(loads(&"[".repeat(10_000)), Err(Crash));
    }
}
