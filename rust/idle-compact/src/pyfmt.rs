//! Python-compatible text and value helpers, so error text, truthiness and string slicing match the Python hook.
use serde_json::Value;
use std::ffi::CStr;
use std::io;

pub type R<T> = Result<T, String>;

pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_none_or(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

pub fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(number) if number.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

pub fn str_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        other => other.to_string(),
    }
}

pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

pub fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

pub fn rstrip(text: &str) -> &str {
    text.trim_end_matches(is_space)
}

fn valid_digits(digits: &str) -> bool {
    !digits.is_empty()
        && !digits.starts_with('_')
        && !digits.ends_with('_')
        && !digits.contains("__")
        && digits.chars().all(|c| c == '_' || c.is_ascii_digit())
}

fn split_sign(text: &str) -> (bool, &str) {
    match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    }
}

/// Python `int(text)` for the plain decimal forms: sign, digits, single underscores between digits.
pub fn py_int(text: &str) -> Option<i64> {
    let (negative, digits) = split_sign(strip(text));
    if !valid_digits(digits) {
        return None;
    }
    let clean: String = digits.chars().filter(|c| *c != '_').collect();
    clean
        .parse::<i64>()
        .ok()
        .map(|n| if negative { -n } else { n })
}

pub fn py_float(text: &str) -> Option<f64> {
    strip(text).parse::<f64>().ok()
}

fn quote_for(text: &str) -> char {
    if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    }
}

fn push_escaped(out: &mut String, c: char, quote: char) {
    match c {
        '\\' => out.push_str("\\\\"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        c if c == quote => {
            out.push('\\');
            out.push(c);
        }
        c => out.push(c),
    }
}

pub fn repr_str(text: &str) -> String {
    let quote = quote_for(text);
    let mut out = String::new();
    out.push(quote);
    text.chars().for_each(|c| push_escaped(&mut out, c, quote));
    out.push(quote);
    out
}

fn strerror(code: i32) -> String {
    unsafe {
        let message = libc::strerror(code);
        if message.is_null() {
            return String::new();
        }
        CStr::from_ptr(message).to_string_lossy().into_owned()
    }
}

/// Text of a Python `OSError` for `path`, such as `[Errno 2] No such file or directory: '/x'`.
pub fn io_text(error: &io::Error, path: &str) -> String {
    match error.raw_os_error() {
        Some(code) => format!("[Errno {}] {}: {}", code, strerror(code), repr_str(path)),
        None => error.to_string(),
    }
}

pub fn round_to(value: f64, digits: usize) -> f64 {
    format!("{:.*}", digits, value).parse().unwrap_or(value)
}

fn is_line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r'
            | '\u{b}'
            | '\u{c}'
            | '\u{1c}'
            | '\u{1d}'
            | '\u{1e}'
            | '\u{85}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// Python `str.splitlines()`: the same line breaks, no trailing empty piece.
pub fn split_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((index, c)) = chars.next() {
        if !is_line_break(c) {
            continue;
        }
        lines.push(&text[start..index]);
        start = index + c.len_utf8();
        if c == '\r' {
            if let Some(&(next, '\n')) = chars.peek() {
                chars.next();
                start = next + 1;
            }
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

pub fn first_chars(text: &str, count: usize) -> String {
    text.chars().take(count).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn py_int_accepts_sign_whitespace_and_underscores() {
        assert_eq!(py_int(" 90_000 "), Some(90000));
        assert_eq!(py_int("-5"), Some(-5));
        assert_eq!(py_int("+7"), Some(7));
    }

    #[test]
    fn py_int_rejects_bad_forms() {
        for bad in ["", "_1", "1_", "1__0", "1.5", "abc", "--1"] {
            assert_eq!(py_int(bad), None, "{bad}");
        }
    }

    #[test]
    fn truthy_follows_python_rules() {
        assert!(!truthy(&json!(0)));
        assert!(!truthy(&json!("")));
        assert!(!truthy(&json!({})));
        assert!(truthy(&json!(0.5)));
        assert!(truthy(&json!([0])));
    }

    #[test]
    fn repr_picks_quotes_like_python() {
        assert_eq!(repr_str("a"), "'a'");
        assert_eq!(repr_str("it's"), "\"it's\"");
        assert_eq!(repr_str("a\nb"), "'a\\nb'");
    }

    #[test]
    fn split_lines_matches_python() {
        assert_eq!(split_lines("a\r\nb\rc\n"), vec!["a", "b", "c"]);
        assert_eq!(split_lines("a\n\nb"), vec!["a", "", "b"]);
        assert_eq!(split_lines(""), Vec::<&str>::new());
        assert_eq!(split_lines("a\u{2028}b"), vec!["a", "b"]);
    }

    #[test]
    fn strip_removes_python_whitespace_including_separators() {
        assert_eq!(strip("\u{1f} x \u{a0}"), "x");
        assert_eq!(rstrip("x  \n"), "x");
    }

    #[test]
    fn io_text_formats_errno_with_path() {
        let error = io::Error::from_raw_os_error(2);
        assert_eq!(
            io_text(&error, "/x"),
            "[Errno 2] No such file or directory: '/x'"
        );
    }

    #[test]
    fn round_to_rounds_half_even_on_the_binary_value() {
        assert_eq!(round_to(0.8567, 3), 0.857);
        assert_eq!(round_to(12.34, 1), 12.3);
    }

    #[test]
    fn first_chars_counts_code_points() {
        assert_eq!(first_chars("❯❯❯", 2), "❯❯");
    }
}
