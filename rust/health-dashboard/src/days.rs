use crate::report::Window;
use ctx_guard_common::bigint::BigInt;
use ctx_guard_common::now_secs;
use ctx_guard_common::pynum::Crash;
use ctx_guard_common::pyobj::strip;
use std::ffi::OsString;

pub const DEFAULT_DAYS: &str = "7";
const SECONDS_PER_DAY: u64 = 86_400;
/// CPython's default limit on the digits `int()` converts from text.
const MAX_INT_DIGITS: usize = 4300;

/// `int(text)` for base 10 with ASCII digits: the canonical decimal text, or `None` where Python
/// raises `ValueError`.
pub fn parse_int(text: &str) -> Option<String> {
    let body = strip(text);
    let (negative, digits) = match body.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, body.strip_prefix('+').unwrap_or(body)),
    };
    let plain = without_underscores(digits)?;
    if plain.len() > MAX_INT_DIGITS {
        return None;
    }
    let sign = if negative { "-" } else { "" };
    BigInt::parse(&format!("{sign}{plain}")).map(|n| n.to_string())
}

/// The digits with single underscores between them removed; `None` for any other underscore.
fn without_underscores(digits: &str) -> Option<String> {
    let bytes = digits.as_bytes();
    let mut plain = String::new();
    for (i, b) in bytes.iter().enumerate() {
        match b {
            b'0'..=b'9' => plain.push(*b as char),
            b'_' if i > 0
                && bytes[i - 1].is_ascii_digit()
                && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) => {}
            _ => return None,
        }
    }
    (!plain.is_empty()).then_some(plain)
}

/// The value after the last `--days` that parses as an int; `7` without one.
pub fn days_from_args(args: &[OsString]) -> String {
    let mut days = DEFAULT_DAYS.to_string();
    for pair in args.windows(2) {
        if pair[0] != "--days" {
            continue;
        }
        if let Some(parsed) = pair[1].to_str().and_then(parse_int) {
            days = parsed;
        }
    }
    days
}

/// Decimal digits times a small factor, as decimal digits.
fn multiply_digits(digits: &str, factor: u64) -> String {
    let mut out: Vec<u8> = Vec::new();
    let mut carry: u64 = 0;
    for b in digits.bytes().rev() {
        let product = (b - b'0') as u64 * factor + carry;
        out.push(b'0' + (product % 10) as u8);
        carry = product / 10;
    }
    while carry > 0 {
        out.push(b'0' + (carry % 10) as u8);
        carry /= 10;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// `time.time() - days * 86400`: the product as a float, or the `OverflowError` it raises.
pub struct DaysWindow {
    span: Option<f64>,
}

impl DaysWindow {
    pub fn new(days: &str) -> DaysWindow {
        let (sign, digits) = match days.strip_prefix('-') {
            Some(rest) => ("-", rest),
            None => ("", days),
        };
        let product = format!("{sign}{}", multiply_digits(digits, SECONDS_PER_DAY));
        DaysWindow {
            span: BigInt::parse(&product).and_then(|n| n.to_f64()),
        }
    }
}

impl Window for DaysWindow {
    fn cutoff(&self) -> Result<f64, Crash> {
        Ok(now_secs() - self.span.ok_or(Crash)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int_text_follows_python_rules() {
        assert_eq!(parse_int(" +0_07 ").as_deref(), Some("7"));
        assert_eq!(parse_int("-0").as_deref(), Some("0"));
        assert_eq!(parse_int("-12").as_deref(), Some("-12"));
        for bad in ["", "_1", "1_", "1__0", "1.0", "0x10", "--1", "+-1", "1 2"] {
            assert_eq!(parse_int(bad), None, "{bad}");
        }
        assert!(parse_int(&"9".repeat(4300)).is_some());
        assert!(parse_int(&"9".repeat(4301)).is_none());
    }

    #[test]
    fn the_last_valid_days_wins() {
        let args: Vec<OsString> = ["--days", "3", "--days", "x", "--json", "--days"]
            .iter()
            .map(OsString::from)
            .collect();
        assert_eq!(days_from_args(&args), "3");
    }

    #[test]
    fn a_huge_span_overflows_and_a_small_one_does_not() {
        assert!(DaysWindow::new(&"9".repeat(400)).cutoff().is_err());
        let window = DaysWindow::new("-1");
        assert!(window.cutoff().unwrap() > now_secs());
        assert_eq!(multiply_digits("12", 86_400), "1036800");
    }
}
