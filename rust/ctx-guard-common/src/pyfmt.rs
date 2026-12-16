/// `format(number, ".{digits}f")`: half to even on the exact binary value, `nan` and `inf` in
/// lower case as Python writes them.
pub fn fixed(number: f64, digits: usize) -> String {
    match special(number) {
        Some(text) => text,
        None => format!("{number:.digits$}"),
    }
}

/// `format(number, ".{digits}%")`: the number times 100 in fixed notation, then `%`.
pub fn percent(number: f64, digits: usize) -> String {
    format!("{}%", fixed(number * 100.0, digits))
}

/// `format(number, "g")`: six significant digits, no trailing zeros, scientific notation below
/// 1e-4 and from 1e6 on.
pub fn general(number: f64) -> String {
    if let Some(text) = special(number) {
        return text;
    }
    if number == 0.0 {
        return if number.is_sign_negative() { "-0" } else { "0" }.to_string();
    }
    let scientific = format!("{number:.5e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if (-4..6).contains(&exponent) {
        let digits = (5 - exponent) as usize;
        return trim_zeros(&format!("{number:.digits$}"));
    }
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{}e{}{:02}", trim_zeros(mantissa), sign, exponent.abs())
}

fn trim_zeros(text: &str) -> String {
    if !text.contains('.') {
        return text.to_string();
    }
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn special(number: f64) -> Option<String> {
    if number.is_nan() {
        return Some("nan".to_string());
    }
    if number.is_infinite() {
        return Some(if number > 0.0 { "inf" } else { "-inf" }.to_string());
    }
    None
}

/// `round(number, digits)` for a float: through the exact decimal value, half to even. NaN and
/// infinity come back unchanged.
pub fn round_float(number: f64, digits: usize) -> f64 {
    if !number.is_finite() {
        return number;
    }
    format!("{number:.digits$}").parse().unwrap_or(number)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_and_percent_round_half_to_even() {
        assert_eq!(fixed(0.125, 2), "0.12");
        assert_eq!(fixed(2.5, 0), "2");
        assert_eq!(fixed(f64::NAN, 1), "nan");
        assert_eq!(percent(0.5, 0), "50%");
        assert_eq!(percent(0.0125, 1), "1.2%");
        assert_eq!(percent(f64::INFINITY, 1), "inf%");
    }

    #[test]
    fn general_matches_python_g() {
        assert_eq!(general(1.5), "1.5");
        assert_eq!(general(100.0), "100");
        assert_eq!(general(1234567.0), "1.23457e+06");
        assert_eq!(general(0.0001), "0.0001");
        assert_eq!(general(0.00001234), "1.234e-05");
        assert_eq!(general(999999.5), "1e+06");
        assert_eq!(general(-0.0), "-0");
        assert_eq!(general(f64::NEG_INFINITY), "-inf");
    }

    #[test]
    fn round_float_keeps_the_sign_of_zero() {
        assert_eq!(round_float(0.125, 2), 0.12);
        assert!(round_float(-0.0001, 3).is_sign_negative());
        assert!(round_float(f64::NAN, 1).is_nan());
    }
}
