use std::cmp::Ordering;

/// The most digits Python 3.11+ turns into an `int` before it raises `ValueError`.
const MAX_STR_DIGITS: usize = 4300;
const LIMB: u64 = 1_000_000_000;

/// An integer as Python prints it: a sign and decimal digits without leading zeros.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PyInt {
    negative: bool,
    digits: String,
}

fn underscores_valid(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    chars.iter().enumerate().all(|(i, c)| {
        *c != '_'
            || (i > 0
                && i + 1 < chars.len()
                && chars[i - 1].is_ascii_digit()
                && chars[i + 1].is_ascii_digit())
    })
}

/// Python's `str.strip()` set: Unicode white space plus the four ASCII separators.
pub fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

pub fn py_strip(text: &str) -> &str {
    text.trim_matches(is_py_space)
}

/// The text Python's number parsers read: outer white space gone, `_` between digits dropped.
fn number_text(text: &str) -> Option<String> {
    let trimmed = py_strip(text);
    underscores_valid(trimmed).then(|| trimmed.replace('_', ""))
}

fn split_sign(text: &str) -> (bool, &str) {
    match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    }
}

fn magnitude_cmp(left: &str, right: &str) -> Ordering {
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

impl PyInt {
    fn new(negative: bool, digits: &str) -> PyInt {
        let trimmed = digits.trim_start_matches('0');
        let digits = if trimmed.is_empty() { "0" } else { trimmed };
        PyInt {
            negative: negative && digits != "0",
            digits: digits.to_string(),
        }
    }

    /// `int(text)`: `None` where Python raises `ValueError`.
    pub fn parse(text: &str) -> Option<PyInt> {
        let cleaned = number_text(text)?;
        let (negative, digits) = split_sign(&cleaned);
        let valid = !digits.is_empty()
            && digits.len() <= MAX_STR_DIGITS
            && digits.bytes().all(|b| b.is_ascii_digit());
        valid.then(|| PyInt::new(negative, digits))
    }

    pub fn from_i64(value: i64) -> PyInt {
        PyInt::new(value < 0, &value.unsigned_abs().to_string())
    }

    /// `int(value)` for a float: cut toward zero; `None` for NaN and infinity.
    pub fn from_f64_trunc(value: f64) -> Option<PyInt> {
        if !value.is_finite() {
            return None;
        }
        let whole = value.trunc();
        if whole.abs() < 4.0e15 {
            return Some(PyInt::from_i64(whole as i64));
        }
        Some(PyInt::new(whole < 0.0, &exact_digits(whole.abs())))
    }

    /// `float(value)`: `None` where Python raises `OverflowError`.
    pub fn to_f64(&self) -> Option<f64> {
        let parsed: f64 = self.to_string().parse().ok()?;
        parsed.is_finite().then_some(parsed)
    }

    pub fn cmp_i64(&self, other: i64) -> Ordering {
        self.cmp(&PyInt::from_i64(other))
    }
}

impl std::fmt::Display for PyInt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.negative {
            f.write_str("-")?;
        }
        f.write_str(&self.digits)
    }
}

impl PartialOrd for PyInt {
    fn partial_cmp(&self, other: &PyInt) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PyInt {
    fn cmp(&self, other: &PyInt) -> Ordering {
        match (self.negative, other.negative) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => magnitude_cmp(&self.digits, &other.digits),
            (true, true) => magnitude_cmp(&other.digits, &self.digits),
        }
    }
}

/// The decimal digits of a whole float of 2^52 or more: its 53-bit mantissa doubled `exponent` times.
fn exact_digits(whole: f64) -> String {
    let bits = whole.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i64 - 1075;
    let mantissa = (bits & ((1 << 52) - 1)) | (1 << 52);
    let mut limbs = vec![
        mantissa % LIMB,
        mantissa / LIMB % LIMB,
        mantissa / LIMB / LIMB,
    ];
    for _ in 0..exponent.max(0) {
        double(&mut limbs);
    }
    limbs_text(&limbs)
}

fn double(limbs: &mut Vec<u64>) {
    let mut carry = 0;
    for limb in limbs.iter_mut() {
        let value = *limb * 2 + carry;
        *limb = value % LIMB;
        carry = value / LIMB;
    }
    if carry > 0 {
        limbs.push(carry);
    }
}

fn limbs_text(limbs: &[u64]) -> String {
    let text: String = limbs
        .iter()
        .rev()
        .map(|limb| format!("{limb:09}"))
        .collect();
    let trimmed = text.trim_start_matches('0');
    if trimmed.is_empty() { "0" } else { trimmed }.to_string()
}

fn is_float_name(text: &str) -> bool {
    matches!(
        text.to_ascii_lowercase().as_str(),
        "inf" | "infinity" | "nan"
    )
}

fn is_decimal_text(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
}

/// `float(text)`: `None` where Python raises `ValueError`.
pub fn parse_float(text: &str) -> Option<f64> {
    let cleaned = number_text(text)?;
    let (_, unsigned) = split_sign(&cleaned);
    if !is_float_name(unsigned) && !is_decimal_text(unsigned) {
        return None;
    }
    cleaned.parse::<f64>().ok()
}

#[cfg(test)]
mod tests {
    use super::{parse_float, py_strip, PyInt};
    use std::cmp::Ordering;

    fn int_text(text: &str) -> Option<String> {
        PyInt::parse(text).map(|n| n.to_string())
    }

    #[test]
    fn reads_int_text_like_python() {
        assert_eq!(int_text(" 0090_000 "), Some("90000".into()));
        assert_eq!(int_text("-0"), Some("0".into()));
        assert_eq!(int_text("+7"), Some("7".into()));
        assert_eq!(int_text("1__0"), None);
        assert_eq!(int_text("_1"), None);
        assert_eq!(int_text("1_"), None);
        assert_eq!(int_text("1.0"), None);
        assert_eq!(int_text(""), None);
        assert_eq!(int_text("-"), None);
        assert_eq!(int_text("- 1"), None);
        assert_eq!(int_text(&"9".repeat(4301)), None);
        assert_eq!(int_text(&"9".repeat(30)), Some("9".repeat(30)));
    }

    #[test]
    fn reads_float_text_like_python() {
        assert_eq!(parse_float(" 1_0.5 "), Some(10.5));
        assert_eq!(parse_float("-Infinity"), Some(f64::NEG_INFINITY));
        assert!(parse_float("nan").is_some_and(f64::is_nan));
        assert_eq!(parse_float("1e400"), Some(f64::INFINITY));
        assert_eq!(parse_float(".5"), Some(0.5));
        assert_eq!(parse_float("5."), Some(5.0));
        assert_eq!(parse_float("0x10"), None);
        assert_eq!(parse_float("1_.5"), None);
        assert_eq!(parse_float("abc"), None);
        assert_eq!(parse_float("1e"), None);
        assert_eq!(parse_float("1e_5"), None);
    }

    #[test]
    fn cuts_floats_to_their_exact_digits() {
        let digits = |f: f64| PyInt::from_f64_trunc(f).map(|n| n.to_string());
        assert_eq!(digits(65000.9), Some("65000".into()));
        assert_eq!(digits(-2.5), Some("-2".into()));
        assert_eq!(digits(1e20), Some("100000000000000000000".into()));
        assert_eq!(digits(2f64.powi(70)), Some("1180591620717411303424".into()));
        assert_eq!(digits(9007199254740993.0), Some("9007199254740992".into()));
        assert_eq!(digits(f64::NAN), None);
        assert_eq!(digits(f64::INFINITY), None);
    }

    #[test]
    fn compares_by_sign_then_size() {
        let big = PyInt::parse(&"9".repeat(25)).unwrap();
        assert_eq!(big.cmp_i64(200000), Ordering::Greater);
        let small = PyInt::parse(&format!("-{}", "9".repeat(25))).unwrap();
        assert_eq!(small.cmp_i64(10000), Ordering::Less);
        assert_eq!(PyInt::from_i64(5).cmp_i64(5), Ordering::Equal);
        assert_eq!(PyInt::from_i64(10).to_f64(), Some(10.0));
        assert_eq!(PyInt::parse(&"9".repeat(400)).unwrap().to_f64(), None);
    }

    #[test]
    fn strips_python_white_space() {
        assert_eq!(py_strip("\u{1f} 5\u{3000}"), "5");
    }
}
