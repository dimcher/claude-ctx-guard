use crate::Crash;
use ctx_guard_common::bigint::BigInt;
use ctx_guard_common::pyjson::{py_float_repr, Value, PY_INT_MAX_STR_DIGITS};
use std::cmp::Ordering;

/// A Python `int` or `float` as the report adds, compares and prints it.
#[derive(Clone, Debug)]
pub enum Num {
    Int(BigInt),
    Float(f64),
}

impl Num {
    pub fn small(value: i64) -> Num {
        Num::Int(BigInt::from_i64(value))
    }

    /// A JSON number or `bool`; anything else is not a number.
    pub fn of(value: &Value) -> Option<Num> {
        match value {
            Value::Bool(flag) => Some(Num::small(i64::from(*flag))),
            Value::Int(digits) => BigInt::parse(digits).map(Num::Int),
            Value::Float(number) => Some(Num::Float(*number)),
            _ => None,
        }
    }

    pub fn truthy(&self) -> bool {
        match self {
            Num::Int(n) => !n.is_zero(),
            Num::Float(f) => *f != 0.0,
        }
    }

    pub fn compare(&self, other: &Num) -> Option<Ordering> {
        match (self, other) {
            (Num::Int(a), Num::Int(b)) => Some(a.cmp(b)),
            (Num::Int(a), Num::Float(b)) => a.cmp_f64(*b),
            (Num::Float(a), Num::Int(b)) => b.cmp_f64(*a).map(Ordering::reverse),
            (Num::Float(a), Num::Float(b)) => a.partial_cmp(b),
        }
    }

    pub fn lt(&self, other: &Num) -> bool {
        self.compare(other) == Some(Ordering::Less)
    }

    pub fn gt(&self, other: &Num) -> bool {
        self.compare(other) == Some(Ordering::Greater)
    }

    /// `float(x)`; an int too large for a float raises `OverflowError`.
    pub fn to_f64(&self) -> Result<f64, Crash> {
        match self {
            Num::Int(n) => n.to_f64().ok_or(Crash("int too large to convert to float")),
            Num::Float(f) => Ok(*f),
        }
    }

    pub fn add(&self, other: &Num) -> Result<Num, Crash> {
        match (self, other) {
            (Num::Int(a), Num::Int(b)) => Ok(Num::Int(a.add(b))),
            _ => Ok(Num::Float(self.to_f64()? + other.to_f64()?)),
        }
    }

    /// `x / 2` as true division.
    pub fn half(&self) -> Result<f64, Crash> {
        match self {
            Num::Int(n) => n
                .div_to_f64(2)
                .ok_or(Crash("integer division result too large for a float")),
            Num::Float(f) => Ok(f / 2.0),
        }
    }

    /// `int(x)`: NaN and infinity raise.
    pub fn truncate(&self) -> Result<BigInt, Crash> {
        match self {
            Num::Int(n) => Ok(n.clone()),
            Num::Float(f) => truncate_float(*f),
        }
    }

    /// `str(x)`, which raises for an int longer than Python's 4300-digit limit.
    pub fn text(&self) -> Result<String, Crash> {
        match self {
            Num::Int(n) => int_text(n),
            Num::Float(f) => Ok(py_float_repr(*f)),
        }
    }

    /// `format(x, ",")`.
    pub fn grouped(&self) -> Result<String, Crash> {
        Ok(group_digits(&self.text()?))
    }

    pub fn to_value(&self) -> Result<Value, Crash> {
        match self {
            Num::Int(n) => Ok(Value::Int(int_text(n)?)),
            Num::Float(f) => Ok(Value::Float(*f)),
        }
    }
}

pub fn truncate_float(value: f64) -> Result<BigInt, Crash> {
    BigInt::from_f64_trunc(value).ok_or(Crash("cannot convert float NaN or infinity to integer"))
}

/// Decimal digits of an int, or the `ValueError` Python raises past 4300 digits.
pub fn int_text(n: &BigInt) -> Result<String, Crash> {
    let text = n.to_string();
    let digits = text.trim_start_matches('-').len();
    if digits > PY_INT_MAX_STR_DIGITS {
        return Err(Crash(
            "exceeds the limit (4300 digits) for integer string conversion",
        ));
    }
    Ok(text)
}

/// Puts a comma between each three digits of the leading digit run, as the `,` format option does.
pub fn group_digits(text: &str) -> String {
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let run = rest.bytes().take_while(u8::is_ascii_digit).count();
    let (digits, tail) = rest.split_at(run);
    let mut grouped = String::with_capacity(text.len() + run / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (run - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("{sign}{grouped}{tail}")
}

/// `round(x)` for a float: halves go to the even neighbour.
pub fn round_half_even(value: f64) -> Result<BigInt, Crash> {
    truncate_float(value.round_ties_even())
}

/// The C `long` the int fast paths of `sum()` read; 32 bits on Windows.
fn c_long(n: &BigInt) -> Option<i64> {
    let value = n.to_i64()?;
    if cfg!(windows) && i32::try_from(value).is_err() {
        return None;
    }
    Some(value)
}

enum SumState {
    Int(i64),
    Float { total: f64, compensation: f64 },
    Generic(Num),
}

/// CPython 3.13 `sum()` from 0: a C fast path for ints, Neumaier-compensated floats, then plain
/// Python addition once a value leaves both fast paths.
pub fn py_sum(items: &[Num]) -> Result<Num, Crash> {
    let mut state = SumState::Int(0);
    for item in items {
        state = sum_step(state, item)?;
    }
    Ok(match state {
        SumState::Int(total) => Num::small(total),
        SumState::Float {
            total,
            compensation,
        } => Num::Float(finish_float(total, compensation)),
        SumState::Generic(total) => total,
    })
}

fn finish_float(total: f64, compensation: f64) -> f64 {
    if compensation != 0.0 && compensation.is_finite() {
        total + compensation
    } else {
        total
    }
}

fn sum_step(state: SumState, item: &Num) -> Result<SumState, Crash> {
    match state {
        SumState::Int(total) => int_step(total, item),
        SumState::Float {
            total,
            compensation,
        } => float_step(total, compensation, item),
        SumState::Generic(total) => Ok(SumState::Generic(total.add(item)?)),
    }
}

fn int_step(total: i64, item: &Num) -> Result<SumState, Crash> {
    if let Num::Int(n) = item {
        if let Some(sum) = c_long(n).and_then(|value| total.checked_add(value)) {
            return Ok(SumState::Int(sum));
        }
        return Ok(SumState::Generic(Num::small(total).add(item)?));
    }
    match Num::small(total).add(item)? {
        Num::Float(f) => Ok(SumState::Float {
            total: f,
            compensation: 0.0,
        }),
        other => Ok(SumState::Generic(other)),
    }
}

fn float_step(total: f64, compensation: f64, item: &Num) -> Result<SumState, Crash> {
    match item {
        Num::Float(x) => Ok(SumState::Float {
            total: total + x,
            compensation: compensation + lost_low_bits(total, *x),
        }),
        Num::Int(n) => match c_long(n) {
            Some(value) => Ok(SumState::Float {
                total: total + value as f64,
                compensation,
            }),
            None => {
                let start = Num::Float(finish_float(total, compensation));
                Ok(SumState::Generic(start.add(item)?))
            }
        },
    }
}

fn lost_low_bits(total: f64, x: f64) -> f64 {
    let t = total + x;
    if total.abs() >= x.abs() {
        (total - t) + x
    } else {
        (x - t) + total
    }
}

#[cfg(test)]
mod tests {
    use super::{group_digits, int_text, py_sum, round_half_even, Num};
    use ctx_guard_common::bigint::BigInt;

    fn float(value: f64) -> Num {
        Num::Float(value)
    }

    fn sum_text(items: &[Num]) -> String {
        match py_sum(items) {
            Ok(total) => total.text().unwrap_or_default(),
            Err(_) => "crash".to_string(),
        }
    }

    #[test]
    fn sum_compensates_floats_but_not_ints_like_cpython() {
        assert_eq!(sum_text(&[float(1e16), float(1.0), Num::small(1)]), "1e+16");
        assert_eq!(
            sum_text(&[float(1e16), float(1.0), float(1.0)]),
            "1.0000000000000002e+16"
        );
        assert_eq!(sum_text(&[Num::small(1), float(0.5), Num::small(1)]), "2.5");
        assert_eq!(sum_text(&[Num::small(2), Num::small(3)]), "5");
    }

    #[test]
    fn sum_of_a_huge_int_and_a_float_overflows() {
        let huge = Num::Int(BigInt::parse(&format!("1{}", "0".repeat(400))).unwrap());
        assert_eq!(sum_text(&[huge, float(1.0)]), "crash");
    }

    #[test]
    fn grouping_touches_only_the_leading_digits() {
        assert_eq!(group_digits("1234567.0"), "1,234,567.0");
        assert_eq!(group_digits("-1234.5"), "-1,234.5");
        assert_eq!(group_digits("1e+16"), "1e+16");
        assert_eq!(group_digits("123"), "123");
        assert_eq!(group_digits("nan"), "nan");
        assert_eq!(group_digits("-1000"), "-1,000");
    }

    #[test]
    fn long_ints_hit_the_digit_limit() {
        let ok = BigInt::parse(&"9".repeat(4300)).unwrap();
        let too_long = BigInt::parse(&"9".repeat(4301)).unwrap();
        assert!(int_text(&ok).is_ok());
        assert!(int_text(&too_long).is_err());
    }

    #[test]
    fn round_goes_to_even() {
        assert_eq!(round_half_even(2.5).unwrap().to_string(), "2");
        assert_eq!(round_half_even(3.5).unwrap().to_string(), "4");
        assert_eq!(round_half_even(-0.5).unwrap().to_string(), "0");
    }
}
