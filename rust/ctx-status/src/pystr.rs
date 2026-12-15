//! Python text rules: `str()` and `repr()` of JSON values, `str.strip()`, and `int()` of text.
//!
//! `repr` escapes the control, separator and format characters Python treats as unprintable, but
//! not every unassigned code point. `int()` of text takes ASCII digits only.
use crate::pynum::{Py, Stop};
use ctx_guard_common::pyjson::{py_float_repr, Value};

const MAX_STR_DIGITS: usize = 4300;

pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

pub fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

pub fn py_str(value: &Value) -> String {
    match value {
        Value::Str(text) => text.clone(),
        other => py_repr(other),
    }
}

fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Int(digits) => digits.clone(),
        Value::Float(number) => py_float_repr(*number),
        Value::Str(text) => repr_text(text),
        Value::List(items) => format!("[{}]", joined(items.iter().map(py_repr))),
        Value::Dict(pairs) => format!("{{{}}}", joined(pairs.iter().map(repr_pair))),
    }
}

fn repr_pair((key, value): &(String, Value)) -> String {
    format!("{}: {}", repr_text(key), py_repr(value))
}

fn joined(parts: impl Iterator<Item = String>) -> String {
    parts.collect::<Vec<_>>().join(", ")
}

fn quote_for(text: &str) -> char {
    if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    }
}

pub fn repr_text(text: &str) -> String {
    let quote = quote_for(text);
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    text.chars()
        .for_each(|c| push_repr_char(&mut out, c, quote));
    out.push(quote);
    out
}

fn push_repr_char(out: &mut String, c: char, quote: char) {
    match c {
        '\\' => out.push_str("\\\\"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        c if c == quote => {
            out.push('\\');
            out.push(c);
        }
        c if is_unprintable(c) => out.push_str(&hex_escape(c)),
        c => out.push(c),
    }
}

fn hex_escape(c: char) -> String {
    let code = c as u32;
    match code {
        0..=0xff => format!("\\x{:02x}", code),
        0x100..=0xffff => format!("\\u{:04x}", code),
        _ => format!("\\U{:08x}", code),
    }
}

fn is_unprintable(c: char) -> bool {
    matches!(
        c as u32,
        0..=0x1f
            | 0x7f..=0xa0
            | 0xad
            | 0x600..=0x605
            | 0x61c
            | 0x6dd
            | 0x70f
            | 0x1680
            | 0x180e
            | 0x2000..=0x200f
            | 0x2028..=0x202f
            | 0x205f..=0x206f
            | 0x3000
            | 0xe000..=0xf8ff
            | 0xfeff
            | 0xfff0..=0xfffb
            | 0xfffe..=0xffff
            | 0xe0000..=0xe007f
            | 0xf0000..
    )
}

/// Python `int(value)` as printed text, for the values a JSON signal can hold.
pub fn int_text(value: &Value) -> Py<String> {
    match value {
        Value::Bool(flag) => Ok(i128::from(*flag).to_string()),
        Value::Int(digits) => Ok(digits.clone()),
        Value::Float(number) => crate::pynum::int_of_float(*number).map(|n| n.to_string()),
        Value::Str(text) => int_of_text(text),
        _ => Err(Stop),
    }
}

fn split_sign(text: &str) -> (bool, &str) {
    match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    }
}

fn valid_digits(digits: &str) -> bool {
    !digits.is_empty()
        && !digits.starts_with('_')
        && !digits.ends_with('_')
        && !digits.contains("__")
        && digits.chars().all(|c| c == '_' || c.is_ascii_digit())
}

fn int_of_text(text: &str) -> Py<String> {
    let (negative, body) = split_sign(strip(text));
    if !valid_digits(body) {
        return Err(Stop);
    }
    let digits: String = body.chars().filter(|c| *c != '_').collect();
    if digits.len() > MAX_STR_DIGITS {
        return Err(Stop);
    }
    Ok(signed(negative, digits.trim_start_matches('0')))
}

fn signed(negative: bool, magnitude: &str) -> String {
    match (magnitude.is_empty(), negative) {
        (true, _) => "0".to_string(),
        (false, true) => format!("-{magnitude}"),
        (false, false) => magnitude.to_string(),
    }
}

/// True when an integer in the value has more digits than Python's default `int` conversion
/// limit, which makes `json.loads` raise `ValueError`.
pub fn exceeds_digit_limit(value: &Value) -> bool {
    match value {
        Value::Int(digits) => digits.trim_start_matches('-').len() > MAX_STR_DIGITS,
        Value::List(items) => items.iter().any(exceeds_digit_limit),
        Value::Dict(pairs) => pairs.iter().any(|(_, v)| exceeds_digit_limit(v)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ctx_guard_common::pyjson::parse;

    fn value(text: &str) -> Value {
        parse(text).ok().unwrap()
    }

    #[test]
    fn str_of_values_matches_python() {
        assert_eq!(py_str(&value("null")), "None");
        assert_eq!(py_str(&value("true")), "True");
        assert_eq!(py_str(&value("1.0")), "1.0");
        assert_eq!(py_str(&value("\"plain\"")), "plain");
        assert_eq!(
            py_str(&value(r#"{"a": [1, "it's", null, false]}"#)),
            r#"{'a': [1, "it's", None, False]}"#
        );
        assert_eq!(py_str(&value(r#"["\u0007 é "]"#)), "['\\x07\\xa0é\\u2028']");
    }

    #[test]
    fn int_of_text_follows_python_int() {
        assert_eq!(int_of_text(" +1_000 "), Ok("1000".to_string()));
        assert_eq!(int_of_text("-007"), Ok("-7".to_string()));
        assert_eq!(int_of_text("-0"), Ok("0".to_string()));
        assert_eq!(int_of_text("1__0"), Err(Stop));
        assert_eq!(int_of_text("1.5"), Err(Stop));
        assert_eq!(int_of_text("_1"), Err(Stop));
        assert_eq!(int_of_text(&"9".repeat(4301)), Err(Stop));
    }

    #[test]
    fn strip_removes_python_whitespace() {
        assert_eq!(strip("\u{1f}\u{3000} x \u{85}"), "x");
    }

    #[test]
    fn digit_limit_is_found_inside_nested_values() {
        let long = format!("[{{\"a\": {}}}]", "1".repeat(4301));
        assert!(exceeds_digit_limit(&value(&long)));
        assert!(!exceeds_digit_limit(&value(&"1".repeat(4300))));
    }
}
