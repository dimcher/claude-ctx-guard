use ctx_guard_common::bigint::BigInt;
use ctx_guard_common::pyjson::PY_INT_MAX_STR_DIGITS;
use std::ffi::{OsStr, OsString};

/// The first code point of each run of ten Unicode decimal digits (category Nd), as Python 15.1
/// data lists them.
const DIGIT_ZEROS: [u32; 68] = [
    0x30, 0x660, 0x6F0, 0x7C0, 0x966, 0x9E6, 0xA66, 0xAE6, 0xB66, 0xBE6, 0xC66, 0xCE6, 0xD66,
    0xDE6, 0xE50, 0xED0, 0xF20, 0x1040, 0x1090, 0x17E0, 0x1810, 0x1946, 0x19D0, 0x1A80, 0x1A90,
    0x1B50, 0x1BB0, 0x1C40, 0x1C50, 0xA620, 0xA8D0, 0xA900, 0xA9D0, 0xA9F0, 0xAA50, 0xABF0, 0xFF10,
    0x104A0, 0x10D30, 0x11066, 0x110F0, 0x11136, 0x111D0, 0x112F0, 0x11450, 0x114D0, 0x11650,
    0x116C0, 0x11730, 0x118E0, 0x11950, 0x11C50, 0x11D50, 0x11DA0, 0x11F50, 0x16A60, 0x16AC0,
    0x16B50, 0x1D7CE, 0x1D7D8, 0x1D7E2, 0x1D7EC, 0x1D7F6, 0x1E140, 0x1E2F0, 0x1E4F0, 0x1E950,
    0x1FBF0,
];

/// Non-ASCII chars Python's `int()` reads as a space. Below 128 only the C `isspace` set counts.
const WIDE_SPACES: [u32; 19] = [
    0x85, 0xA0, 0x1680, 0x2000, 0x2001, 0x2002, 0x2003, 0x2004, 0x2005, 0x2006, 0x2007, 0x2008,
    0x2009, 0x200A, 0x2028, 0x2029, 0x202F, 0x205F, 0x3000,
];

fn decimal_value(c: char) -> Option<u8> {
    let code = c as u32;
    DIGIT_ZEROS
        .iter()
        .find(|&&zero| (zero..zero + 10).contains(&code))
        .map(|zero| (code - zero) as u8)
}

fn is_int_space(c: char) -> bool {
    let code = c as u32;
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r') || WIDE_SPACES.contains(&code)
}

/// The ASCII digits of a body like `1_000`: single underscores between digits only.
fn digits_of(body: &str) -> Option<String> {
    let mut digits = String::with_capacity(body.len());
    let mut after_underscore = true;
    for c in body.chars() {
        if c == '_' {
            if after_underscore {
                return None;
            }
            after_underscore = true;
            continue;
        }
        digits.push(char::from(b'0' + decimal_value(c)?));
        after_underscore = false;
    }
    (!after_underscore).then_some(digits)
}

/// Python's `int(text)`, or `None` where it raises `ValueError`.
pub fn python_int(text: &str) -> Option<BigInt> {
    let trimmed = text.trim_matches(is_int_space);
    let (negative, body) = match trimmed.chars().next() {
        Some('-') => (true, &trimmed[1..]),
        Some('+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    let digits = digits_of(body)?;
    if digits.len() > PY_INT_MAX_STR_DIGITS {
        return None;
    }
    let value = BigInt::parse(&digits)?;
    Some(if negative { value.negated() } else { value })
}

/// The argument after the first `flag` in argv, when there is one.
pub fn argument_value<'a>(argv: &'a [OsString], flag: &str) -> Option<&'a OsStr> {
    let index = argv.iter().position(|arg| arg == flag)?;
    argv.get(index + 1).map(OsString::as_os_str)
}

pub fn has_flag(argv: &[OsString], flag: &str) -> bool {
    argv.iter().any(|arg| arg == flag)
}

#[cfg(test)]
mod tests {
    use super::{argument_value, python_int};
    use std::ffi::OsString;

    fn int_text(text: &str) -> Option<String> {
        python_int(text).map(|n| n.to_string())
    }

    #[test]
    fn reads_what_python_int_reads() {
        assert_eq!(int_text(" 14 ").as_deref(), Some("14"));
        assert_eq!(int_text("+0_7").as_deref(), Some("7"));
        assert_eq!(int_text("-3").as_deref(), Some("-3"));
        assert_eq!(int_text("\u{3000}\u{663}_4\u{85}").as_deref(), Some("34"));
        assert_eq!(int_text("007").as_deref(), Some("7"));
    }

    #[test]
    fn refuses_what_python_int_refuses() {
        for text in [
            "", "+", "1__2", "_1", "1_", "+_1", "\u{1c}7", "\u{b2}", "1.5", "- 7",
        ] {
            assert_eq!(int_text(text), None, "{text:?}");
        }
    }

    #[test]
    fn digit_limit_counts_leading_zeros_but_not_underscores() {
        assert!(python_int(&"1".repeat(4300)).is_some());
        assert!(python_int(&"1".repeat(4301)).is_none());
        assert!(python_int(&format!("{}7", "0".repeat(4300))).is_none());
        assert!(python_int(&format!("{}1", "1_".repeat(4299))).is_some());
    }

    #[test]
    fn value_follows_the_first_flag() {
        let argv: Vec<OsString> = ["x", "--days", "3", "--days", "9"]
            .map(OsString::from)
            .into();
        assert_eq!(
            argument_value(&argv, "--days").and_then(|v| v.to_str()),
            Some("3")
        );
        let last: Vec<OsString> = ["x", "--days"].map(OsString::from).into();
        assert!(argument_value(&last, "--days").is_none());
    }
}
