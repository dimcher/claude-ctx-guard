use crate::bigint::BigInt;
use crate::num::Num;
use std::io;
use std::path::Path;

/// `str.isspace()` for one character.
pub fn is_py_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n'
            | '\x0b'
            | '\x0c'
            | '\r'
            | '\x1c'..='\x1f'
            | ' '
            | '\u{85}'
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
    )
}

/// `str.strip()` with no argument.
pub fn py_strip(text: &str) -> &str {
    text.trim_matches(is_py_space)
}

/// `str.split()` with no argument.
pub fn py_split(text: &str) -> Vec<&str> {
    text.split(is_py_space)
        .filter(|part| !part.is_empty())
        .collect()
}

fn split_sign(text: &str) -> (bool, &str) {
    match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    }
}

/// Digits with single underscores only between them, as Python number literals allow.
fn without_underscores(digits: &str) -> Option<String> {
    let bytes = digits.as_bytes();
    if bytes.first() == Some(&b'_') || bytes.last() == Some(&b'_') || digits.contains("__") {
        return None;
    }
    Some(digits.replace('_', ""))
}

/// `int(text)` for a string: `None` where Python raises `ValueError`. Only ASCII digits count.
pub fn py_int(text: &str) -> Option<BigInt> {
    let (negative, body) = split_sign(py_strip(text));
    let digits = without_underscores(body)?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if digits.len() > ctx_guard_common::pyjson::PY_INT_MAX_STR_DIGITS {
        return None;
    }
    let value = BigInt::parse(&digits)?;
    Some(if negative { value.negated() } else { value })
}

fn is_float_word(body: &str) -> bool {
    matches!(
        body.to_ascii_lowercase().as_str(),
        "inf" | "infinity" | "nan"
    )
}

fn float_body_ok(body: &str) -> bool {
    let (mantissa, exponent) = match body.find(['e', 'E']) {
        Some(at) => (&body[..at], Some(&body[at + 1..])),
        None => (body, None),
    };
    let (whole, fraction) = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (mantissa, None),
    };
    let digit_part = |part: &str| part.bytes().all(|b| b.is_ascii_digit() || b == b'_');
    let has_digits = !whole.is_empty() || fraction.is_some_and(|f| !f.is_empty());
    let exponent_ok = exponent.is_none_or(|e| {
        let (_, digits) = split_sign(e);
        !digits.is_empty() && digit_part(digits) && without_underscores(digits).is_some()
    });
    has_digits
        && digit_part(whole)
        && without_underscores(whole).is_some()
        && fraction.is_none_or(|f| digit_part(f) && without_underscores(f).is_some())
        && exponent_ok
}

/// `float(text)` for a string: `None` where Python raises `ValueError`.
pub fn py_float(text: &str) -> Option<f64> {
    let stripped = py_strip(text);
    let (negative, body) = split_sign(stripped);
    if !is_float_word(body) && !float_body_ok(body) {
        return None;
    }
    let value: f64 = body.replace('_', "").to_ascii_lowercase().parse().ok()?;
    Some(if negative { -value } else { value })
}

/// The number Python's `int(text)` or `float(text)` gives for an environment value.
pub fn parse_number(text: &str, as_float: bool) -> Option<Num> {
    if as_float {
        py_float(text).map(Num::Float)
    } else {
        py_int(text).map(Num::Int)
    }
}

/// `repr(str)`: single quotes unless the text holds one and no double quote.
pub fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        push_repr_char(&mut out, c, quote);
    }
    out.push(quote);
    out
}

fn push_repr_char(out: &mut String, c: char, quote: char) {
    match c {
        '\\' => out.push_str("\\\\"),
        '\t' => out.push_str("\\t"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        c if c == quote => {
            out.push('\\');
            out.push(c);
        }
        c if is_printable(c) => out.push(c),
        c => out.push_str(&hex_escape(c as u32)),
    }
}

fn hex_escape(code: u32) -> String {
    match code {
        0..=0xff => format!("\\x{code:02x}"),
        0x100..=0xffff => format!("\\u{code:04x}"),
        _ => format!("\\U{code:08x}"),
    }
}

/// `str.isprintable` for the characters a request line or a path is likely to hold.
fn is_printable(c: char) -> bool {
    let code = c as u32;
    if code < 0x20 || (0x7f..=0xa0).contains(&code) {
        return false;
    }
    !matches!(
        code,
        0xad | 0x600..=0x605
            | 0x61c
            | 0x6dd
            | 0x70f
            | 0x1680
            | 0x180e
            | 0x2000..=0x200f
            | 0x2028..=0x202f
            | 0x205f..=0x2064
            | 0x2066..=0x206f
            | 0x3000
            | 0xe000..=0xf8ff
            | 0xfeff
            | 0xfff9..=0xfffb
            | 0xe0001
            | 0xe0020..=0xe007f
            | 0xf0000..=0x10ffff
    )
}

/// The C library's text for an error number, as Python's `strerror` shows it.
#[cfg(unix)]
fn strerror(code: i32) -> String {
    unsafe {
        let text = libc::strerror(code);
        if text.is_null() {
            return format!("Unknown error {code}");
        }
        std::ffi::CStr::from_ptr(text)
            .to_string_lossy()
            .into_owned()
    }
}

/// The start of `str(OSError)`: `[Errno N] text`.
#[cfg(unix)]
fn error_prefix(error: &io::Error) -> String {
    let code = error.raw_os_error().unwrap_or(0);
    format!("[Errno {code}] {}", strerror(code))
}

/// The start of `str(OSError)` for a Windows API call: `[WinError N] text`, without the
/// trailing dot CPython drops from the system message.
#[cfg(windows)]
fn error_prefix(error: &io::Error) -> String {
    ctx_guard_common::winerror::win_prefix(error)
}

#[cfg(unix)]
fn crt_error_prefix(error: &io::Error) -> String {
    error_prefix(error)
}

/// A C runtime call such as `open()` reports an errno on Windows too: `[Errno 13] text`.
#[cfg(windows)]
fn crt_error_prefix(error: &io::Error) -> String {
    ctx_guard_common::winerror::crt_prefix(error)
}

/// `str(OSError)` for an error raised on one path: `[Errno N] text: 'path'`.
pub fn os_error(error: &io::Error, path: &Path) -> String {
    let shown = py_repr(&path.to_string_lossy());
    format!("{}: {shown}", error_prefix(error))
}

/// `str(OSError)` for `open()` or `os.open` on one path, which Windows Python words with an errno.
pub fn crt_error(error: &io::Error, path: &Path) -> String {
    let shown = py_repr(&path.to_string_lossy());
    format!("{}: {shown}", crt_error_prefix(error))
}

/// `str(OSError)` for an error raised on two paths, as `os.replace` reports it.
pub fn os_error_two(error: &io::Error, from: &Path, to: &Path) -> String {
    let from = py_repr(&from.to_string_lossy());
    let to = py_repr(&to.to_string_lossy());
    format!("{}: {from} -> {to}", error_prefix(error))
}

#[cfg(test)]
mod tests {
    use super::{py_float, py_int, py_repr, py_split};

    #[test]
    fn reads_ints_like_python() {
        assert_eq!(
            py_int(" +1_000 ").map(|n| n.to_string()),
            Some("1000".into())
        );
        assert_eq!(py_int("007").map(|n| n.to_string()), Some("7".into()));
        assert!(py_int("1__0").is_none());
        assert!(py_int("_1").is_none());
        assert!(py_int("1.0").is_none());
        assert!(py_int("").is_none());
    }

    #[test]
    fn reads_floats_like_python() {
        assert_eq!(py_float("1_0.5"), Some(10.5));
        assert_eq!(py_float(" -Infinity"), Some(f64::NEG_INFINITY));
        assert!(py_float("nan").is_some_and(f64::is_nan));
        assert_eq!(py_float(".5e1"), Some(5.0));
        assert!(py_float("1e").is_none());
        assert!(py_float(".").is_none());
        assert!(py_float("0x10").is_none());
        assert!(py_float("infinit").is_none());
    }

    #[test]
    fn splits_and_quotes() {
        assert_eq!(
            py_split(" GET\x1c/ HTTP/1.0 "),
            vec!["GET", "/", "HTTP/1.0"]
        );
        assert_eq!(py_repr("a'b"), "\"a'b\"");
        assert_eq!(py_repr("\u{85}"), "'\\x85'");
    }
}
