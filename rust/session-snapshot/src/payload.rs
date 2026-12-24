//! The Stop payload: strict UTF-8 JSON that must be an object, and its transcript path.
use ctx_guard_common::pyjson::{self, ParseOptions, Parsed, Value};
use ctx_guard_common::surrogates::SURROGATE_BASE;
use std::path::PathBuf;

pub enum TranscriptPath {
    File(PathBuf),
    Missing,
    Unusable,
}

/// A lone surrogate escape is kept as a place-holder, so the record can write it back as Python does.
pub fn parse_object(text: &str) -> Option<Value> {
    let options = ParseOptions {
        surrogate_base: Some(SURROGATE_BASE),
        ..ParseOptions::default()
    };
    match pyjson::parse_with(text, options) {
        Ok(Parsed {
            value: value @ Value::Dict(_),
            ..
        }) => Some(value),
        _ => None,
    }
}

pub fn parse(input: &[u8]) -> Option<Value> {
    parse_object(std::str::from_utf8(input).ok()?)
}

fn existing_file(path: &str) -> TranscriptPath {
    let file = PathBuf::from(path);
    if file.is_file() {
        TranscriptPath::File(file)
    } else {
        TranscriptPath::Missing
    }
}

/// Python's `os.path.isfile` raises on a list, object or float, which ends the hook without a log row.
pub fn transcript_path(payload: &Value) -> TranscriptPath {
    match payload.get("transcript_path") {
        None | Some(Value::Null) => TranscriptPath::Missing,
        Some(Value::Str(path)) if path.is_empty() => TranscriptPath::Missing,
        Some(Value::Str(path)) => existing_file(path),
        Some(Value::Int(_)) | Some(Value::Bool(_)) => TranscriptPath::Missing,
        Some(_) => TranscriptPath::Unusable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path_of(text: &str) -> TranscriptPath {
        transcript_path(&parse(text.as_bytes()).unwrap())
    }

    #[test]
    fn only_an_object_is_a_payload() {
        assert!(parse(b"[1]").is_none());
        assert!(parse(b"\xff{}").is_none());
        assert!(parse(b"{}").is_some());
    }

    #[test]
    fn a_missing_or_empty_path_is_missing() {
        assert!(matches!(path_of("{}"), TranscriptPath::Missing));
        assert!(matches!(
            path_of(r#"{"transcript_path": ""}"#),
            TranscriptPath::Missing
        ));
        assert!(matches!(
            path_of(r#"{"transcript_path": "/no/such/file"}"#),
            TranscriptPath::Missing
        ));
    }

    #[test]
    fn a_list_path_ends_the_hook() {
        assert!(matches!(
            path_of(r#"{"transcript_path": [1]}"#),
            TranscriptPath::Unusable
        ));
    }
}
