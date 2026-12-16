use crate::bigint::BigInt;
use crate::pyjson::{py_float_repr, Value};
use std::cmp::Ordering;

/// Python raised here: the caller stops the way the Python code stops on the exception.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Crash;

/// A Python `int` or `float` as the dashboard's arithmetic sees it; a `bool` arrives as an `int`.
#[derive(Clone, Debug)]
pub enum Num {
    Int(BigInt),
    Float(f64),
}

impl Num {
    /// `isinstance(value, (int, float))`, which a `bool` passes.
    pub fn of(value: &Value) -> Option<Num> {
        match value {
            Value::Bool(flag) => Some(Num::small(*flag as i64)),
            Value::Int(digits) => BigInt::parse(digits).map(Num::Int),
            Value::Float(number) => Some(Num::Float(*number)),
            _ => None,
        }
    }

    pub fn small(value: i64) -> Num {
        Num::Int(BigInt::from_i64(value))
    }

    pub fn to_value(&self) -> Value {
        match self {
            Num::Int(n) => Value::Int(n.to_string()),
            Num::Float(f) => Value::Float(*f),
        }
    }

    /// `str(x)`: digits for an int, `repr` for a float.
    pub fn text(&self) -> String {
        match self {
            Num::Int(n) => n.to_string(),
            Num::Float(f) => py_float_repr(*f),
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

    pub fn le(&self, other: &Num) -> bool {
        matches!(self.compare(other), Some(Ordering::Less | Ordering::Equal))
    }

    pub fn ge(&self, other: &Num) -> bool {
        matches!(
            self.compare(other),
            Some(Ordering::Greater | Ordering::Equal)
        )
    }

    pub fn same_value(&self, other: &Num) -> bool {
        self.compare(other) == Some(Ordering::Equal)
    }

    pub fn is_positive(&self) -> bool {
        self.gt(&Num::small(0))
    }

    /// `float(x)`; an int too large for a float raises `OverflowError` in Python.
    pub fn to_f64(&self) -> Result<f64, Crash> {
        match self {
            Num::Int(n) => n.to_f64().ok_or(Crash),
            Num::Float(f) => Ok(*f),
        }
    }

    pub fn sub(&self, other: &Num) -> Result<Num, Crash> {
        match (self, other) {
            (Num::Int(a), Num::Int(b)) => Ok(Num::Int(a.sub(b))),
            _ => Ok(Num::Float(self.to_f64()? - other.to_f64()?)),
        }
    }

    pub fn add(&self, other: &Num) -> Result<Num, Crash> {
        match (self, other) {
            (Num::Int(a), Num::Int(b)) => Ok(Num::Int(a.add(b))),
            _ => Ok(Num::Float(self.to_f64()? + other.to_f64()?)),
        }
    }

    pub fn abs(&self) -> Num {
        match self {
            Num::Int(n) => Num::Int(n.abs()),
            Num::Float(f) => Num::Float(f.abs()),
        }
    }

    /// `int(x)`: NaN and infinity raise.
    pub fn truncate(&self) -> Result<BigInt, Crash> {
        match self {
            Num::Int(n) => Ok(n.clone()),
            Num::Float(f) => BigInt::from_f64_trunc(*f).ok_or(Crash),
        }
    }

    /// `round(x)`: half to even, NaN and infinity raise.
    pub fn round(&self) -> Result<BigInt, Crash> {
        match self {
            Num::Int(n) => Ok(n.clone()),
            Num::Float(f) => BigInt::from_f64_trunc(f.round_ties_even()).ok_or(Crash),
        }
    }

    /// `round(x, 1)`: an int stays as it is, a float is rounded through its exact decimal value.
    pub fn round_tenths(&self) -> Num {
        match self {
            Num::Int(_) => self.clone(),
            Num::Float(f) if !f.is_finite() => self.clone(),
            Num::Float(f) => Num::Float(format!("{f:.1}").parse().unwrap_or(*f)),
        }
    }

    /// `x / count` for a list length `count`.
    pub fn div_count(&self, count: usize) -> Result<f64, Crash> {
        match self {
            Num::Int(n) => n.div_to_f64(count as u64).ok_or(Crash),
            Num::Float(f) => Ok(f / count as f64),
        }
    }
}

enum SumState {
    Int(i64),
    Float { total: f64, compensation: f64 },
    Generic(Num),
}

/// CPython 3.13 `sum()`: a C `long` fast path for ints, Neumaier-compensated floats, then plain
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
        if let Some(sum) = n.to_i64().and_then(|value| total.checked_add(value)) {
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
        Num::Float(x) => {
            let t = total + x;
            let lost = if total.abs() >= x.abs() {
                (total - t) + x
            } else {
                (x - t) + total
            };
            Ok(SumState::Float {
                total: t,
                compensation: compensation + lost,
            })
        }
        Num::Int(n) => match n.to_i64() {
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

/// Index of the first largest item, as `max()` keeps the first of equal values.
pub fn py_max(items: &[Num]) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (index, item) in items.iter().enumerate() {
        match best {
            Some(current) if !item.gt(&items[current]) => {}
            _ => best = Some(index),
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::{py_sum, Num};

    fn float(value: f64) -> Num {
        Num::Float(value)
    }

    fn sum_text(items: &[Num]) -> String {
        match py_sum(items) {
            Ok(Num::Float(f)) => crate::pyjson::float_repr(f),
            Ok(Num::Int(n)) => n.to_string(),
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
    }

    #[test]
    fn round_halves_to_even() {
        assert_eq!(float(2.5).round().ok().unwrap().to_string(), "2");
        assert_eq!(float(3.5).round().ok().unwrap().to_string(), "4");
        assert!(float(f64::INFINITY).round().is_err());
    }

    #[test]
    fn round_tenths_uses_the_exact_decimal_value() {
        assert!(matches!(float(0.25).round_tenths(), Num::Float(f) if f == 0.2));
        assert!(matches!(float(0.35).round_tenths(), Num::Float(f) if f == 0.3));
    }
}
