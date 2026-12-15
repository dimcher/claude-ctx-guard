//! Python number rules for the values the status text does arithmetic on.
//!
//! Integers are held as i128. A value or result outside that range stops the report, where Python
//! would go on with a big integer. True division of integers above 2^53 can round differently.
use ctx_guard_common::pyjson::{py_float_repr, Value};

/// Python would raise here, so the hook prints nothing.
#[derive(Debug, PartialEq)]
pub struct Stop;

pub type Py<T> = Result<T, Stop>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Num {
    Int(i128),
    Float(f64),
}

const I128_LIMIT: f64 = 170_141_183_460_469_231_731_687_303_715_884_105_728.0;

pub fn num_of(value: &Value) -> Py<Num> {
    match value {
        Value::Bool(flag) => Ok(Num::Int(i128::from(*flag))),
        Value::Int(digits) => digits.parse().map(Num::Int).map_err(|_| Stop),
        Value::Float(number) => Ok(Num::Float(*number)),
        _ => Err(Stop),
    }
}

/// Python `int(x)` for a float: truncates, and raises on NaN and infinity.
pub fn int_of_float(number: f64) -> Py<i128> {
    let whole = number.trunc();
    if !whole.is_finite() || whole.abs() >= I128_LIMIT {
        return Err(Stop);
    }
    Ok(whole as i128)
}

/// CPython's `float // float`, including how it snaps the quotient and signs a zero result.
pub fn float_floor_div(dividend: f64, divisor: f64) -> f64 {
    let rest = dividend % divisor;
    let mut quotient = (dividend - rest) / divisor;
    if rest != 0.0 && (divisor < 0.0) != (rest < 0.0) {
        quotient -= 1.0;
    }
    if quotient == 0.0 {
        return 0.0_f64.copysign(dividend / divisor);
    }
    snap(quotient)
}

fn snap(quotient: f64) -> f64 {
    let floor = quotient.floor();
    if quotient - floor > 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

impl Num {
    pub fn to_f64(self) -> f64 {
        match self {
            Num::Int(number) => number as f64,
            Num::Float(number) => number,
        }
    }

    pub fn sub(self, other: Num) -> Py<Num> {
        match (self, other) {
            (Num::Int(left), Num::Int(right)) => left.checked_sub(right).map(Num::Int).ok_or(Stop),
            _ => Ok(Num::Float(self.to_f64() - other.to_f64())),
        }
    }

    pub fn true_div(self, other: Num) -> f64 {
        self.to_f64() / other.to_f64()
    }

    pub fn floor_div(self, divisor: i128) -> Num {
        match self {
            Num::Int(number) => Num::Int(number.div_euclid(divisor)),
            Num::Float(number) => Num::Float(float_floor_div(number, divisor as f64)),
        }
    }

    pub fn is_positive(self) -> bool {
        match self {
            Num::Int(number) => number > 0,
            Num::Float(number) => number > 0.0,
        }
    }

    pub fn below(self, bound: i128) -> bool {
        match self {
            Num::Int(number) => number < bound,
            Num::Float(number) => number < bound as f64,
        }
    }

    pub fn above(self, bound: i128) -> bool {
        match self {
            Num::Int(number) => number > bound,
            Num::Float(number) => number > bound as f64,
        }
    }

    pub fn int(self) -> Py<i128> {
        match self {
            Num::Int(number) => Ok(number),
            Num::Float(number) => int_of_float(number),
        }
    }

    pub fn text(self) -> String {
        match self {
            Num::Int(number) => number.to_string(),
            Num::Float(number) => py_float_repr(number),
        }
    }
}

/// Python `max(0, x)`: keeps the int 0 unless x is greater, so NaN gives 0.
pub fn max_zero(number: f64) -> Num {
    if number > 0.0 {
        Num::Float(number)
    } else {
        Num::Int(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_floor_div_matches_cpython() {
        assert_eq!(float_floor_div(12345.0, 1000.0), 12.0);
        assert_eq!(float_floor_div(-1.0, 1000.0), -1.0);
        assert!(float_floor_div(f64::INFINITY, 1000.0).is_nan());
        assert!(float_floor_div(f64::NAN, 60.0).is_nan());
        assert!(float_floor_div(-0.5, 1000.0) == -1.0);
        assert!(float_floor_div(0.5, 1000.0).is_sign_positive());
        assert!(float_floor_div(-0.0, 1000.0).is_sign_negative());
    }

    #[test]
    fn int_division_floors_toward_negative_infinity() {
        assert_eq!(Num::Int(-1).floor_div(1000), Num::Int(-1));
        assert_eq!(Num::Int(1999).floor_div(1000), Num::Int(1));
    }

    #[test]
    fn int_of_float_truncates_and_refuses_nan_and_infinity() {
        assert_eq!(int_of_float(-2.9), Ok(-2));
        assert_eq!(int_of_float(f64::NAN), Err(Stop));
        assert_eq!(int_of_float(f64::INFINITY), Err(Stop));
        assert_eq!(int_of_float(1e300), Err(Stop));
    }

    #[test]
    fn bool_counts_as_int_and_text_is_refused() {
        assert_eq!(num_of(&Value::Bool(true)), Ok(Num::Int(1)));
        assert_eq!(num_of(&Value::Str("5".into())), Err(Stop));
    }

    #[test]
    fn max_zero_keeps_int_zero_for_nan_and_negatives() {
        assert_eq!(max_zero(f64::NAN), Num::Int(0));
        assert_eq!(max_zero(-3.0), Num::Int(0));
        assert_eq!(max_zero(2.5), Num::Float(2.5));
    }

    #[test]
    fn float_text_is_python_repr() {
        assert_eq!(Num::Float(12.0).text(), "12.0");
        assert_eq!(Num::Float(f64::NAN).text(), "nan");
        assert_eq!(Num::Float(1e16).text(), "1e+16");
    }
}
