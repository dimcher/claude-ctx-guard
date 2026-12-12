//! Reads the hook payload from stdin and words JSON errors the way Python's `json` module does.
use crate::pyfmt::{type_name, R};
use serde_json::{Map, Value};
use std::io::Read;

fn is_json_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

fn position_text(text: &str, char_index: usize) -> String {
    let before: Vec<char> = text.chars().take(char_index).collect();
    let line = before.iter().filter(|c| **c == '\n').count() + 1;
    let column = match before.iter().rposition(|c| *c == '\n') {
        Some(newline) => char_index - newline,
        None => char_index + 1,
    };
    format!("line {} column {} (char {})", line, column, char_index)
}

fn first_value_index(text: &str) -> usize {
    text.chars().take_while(|c| is_json_space(*c)).count()
}

fn char_index_of_byte(text: &str, byte: usize) -> usize {
    text[..byte.min(text.len())].chars().count()
}

fn extra_data_error(text: &str) -> Option<String> {
    let mut stream = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    stream.next()?.ok()?;
    let end = stream.byte_offset();
    let rest = &text[end..];
    let skipped = rest.chars().take_while(|c| is_json_space(*c)).count();
    if rest.chars().all(is_json_space) {
        return None;
    }
    let index = char_index_of_byte(text, end) + skipped;
    Some(format!("Extra data: {}", position_text(text, index)))
}

fn describe_json_error(text: &str, error: &serde_json::Error) -> String {
    if let Some(extra) = extra_data_error(text) {
        return extra;
    }
    let start = first_value_index(text);
    let first = text.chars().nth(start);
    if !matches!(first, Some('{') | Some('[') | Some('"')) {
        return format!("Expecting value: {}", position_text(text, start));
    }
    error.to_string()
}

fn into_object(value: Value) -> R<Map<String, Value>> {
    match value {
        Value::Object(map) => Ok(map),
        other => Err(format!(
            "'{}' object has no attribute 'get'",
            type_name(&other)
        )),
    }
}

pub fn parse_payload(text: &str) -> R<Map<String, Value>> {
    if let Some(value) = ctx_guard_common::parse_lenient(text) {
        return into_object(value);
    }
    let error =
        serde_json::from_str::<Value>(text).expect_err("lenient parse failed, so serde fails too");
    Err(describe_json_error(text, &error))
}

pub fn read_payload() -> R<Map<String, Value>> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    let text = String::from_utf8(bytes).map_err(|error| error.to_string())?;
    parse_payload(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_reports_expecting_value() {
        assert_eq!(
            parse_payload("").unwrap_err(),
            "Expecting value: line 1 column 1 (char 0)"
        );
    }

    #[test]
    fn plain_text_reports_expecting_value() {
        assert_eq!(
            parse_payload("not json").unwrap_err(),
            "Expecting value: line 1 column 1 (char 0)"
        );
    }

    #[test]
    fn leading_whitespace_moves_the_position() {
        assert_eq!(
            parse_payload("  x").unwrap_err(),
            "Expecting value: line 1 column 3 (char 2)"
        );
    }

    #[test]
    fn trailing_data_reports_extra_data() {
        assert_eq!(
            parse_payload("{} x").unwrap_err(),
            "Extra data: line 1 column 4 (char 3)"
        );
    }

    #[test]
    fn non_object_payload_reports_missing_get() {
        assert_eq!(
            parse_payload("[]").unwrap_err(),
            "'list' object has no attribute 'get'"
        );
        assert_eq!(
            parse_payload("null").unwrap_err(),
            "'NoneType' object has no attribute 'get'"
        );
        assert_eq!(
            parse_payload("\"s\"").unwrap_err(),
            "'str' object has no attribute 'get'"
        );
    }

    #[test]
    fn object_payload_parses() {
        assert!(parse_payload("{\"a\": 1}").unwrap().contains_key("a"));
    }
}
