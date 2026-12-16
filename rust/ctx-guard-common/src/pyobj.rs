use crate::bigint::BigInt;
use crate::pyjson::{py_float_repr, Value};
use crate::pynum::{Crash, Num};
use crate::surrogates::python_code;
use std::cmp::Ordering;

/// Whitespace as `str.strip()` sees it, which includes the separators U+001C..U+001F.
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `str.strip()` with no argument.
pub fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// `str(value)` for a value read from JSON; containers print as their `repr`.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::Str(text) => text.clone(),
        other => py_repr(other),
    }
}

/// `repr(value)`. It escapes the control, separator and format characters Python treats as
/// unprintable, and each lone-surrogate place-holder as its surrogate, but not every unassigned
/// code point.
pub fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Int(digits) => int_digits(digits),
        Value::Float(number) => py_float_repr(*number),
        Value::Str(text) => repr_text(text),
        Value::List(items) => format!("[{}]", joined(items.iter().map(py_repr))),
        Value::Dict(pairs) => format!("{{{}}}", joined(pairs.iter().map(repr_pair))),
    }
}

/// The digits Python prints for a JSON integer, which reads `-0` as `0`.
pub fn int_digits(digits: &str) -> String {
    BigInt::parse(digits).map_or_else(|| digits.to_string(), |n| n.to_string())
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
        c if is_unprintable(python_code(c)) => out.push_str(&hex_escape(python_code(c))),
        c => out.push(c),
    }
}

fn hex_escape(code: u32) -> String {
    match code {
        0..=0xff => format!("\\x{:02x}", code),
        0x100..=0xffff => format!("\\u{:04x}", code),
        _ => format!("\\U{:08x}", code),
    }
}

fn is_unprintable(code: u32) -> bool {
    matches!(
        code,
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
            | 0xd800..=0xdfff
            | 0xe000..=0xf8ff
            | 0xfeff
            | 0xfff0..=0xfffb
            | 0xfffe..=0xffff
            | 0xe0000..=0xe007f
            | 0xf0000..
    )
}

/// Code-point order, with each place-holder sorting where its surrogate does.
pub fn text_cmp(left: &str, right: &str) -> Ordering {
    left.chars()
        .map(python_code)
        .cmp(right.chars().map(python_code))
}

/// `left == right`. A NaN is not equal to itself here, but inside a list or a dict it is, because
/// every JSON NaN is one object and container comparison checks identity first.
pub fn py_eq(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Str(a), Value::Str(b)) => a == b,
        (Value::List(a), Value::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_or_eq(x, y))
        }
        (Value::Dict(a), Value::Dict(b)) => dicts_eq(a, b),
        _ => match (Num::of(left), Num::of(right)) {
            (Some(a), Some(b)) => a.same_value(&b),
            _ => false,
        },
    }
}

fn is_nan(value: &Value) -> bool {
    matches!(value, Value::Float(number) if number.is_nan())
}

fn same_or_eq(left: &Value, right: &Value) -> bool {
    (is_nan(left) && is_nan(right)) || py_eq(left, right)
}

fn dicts_eq(left: &[(String, Value)], right: &[(String, Value)]) -> bool {
    left.len() == right.len()
        && left.iter().all(|(key, value)| {
            right
                .iter()
                .find(|(other, _)| other == key)
                .is_some_and(|(_, other)| same_or_eq(value, other))
        })
}

/// `left < right`; values Python cannot order raise `TypeError`.
pub fn py_lt(left: &Value, right: &Value) -> Result<bool, Crash> {
    match (left, right) {
        (Value::Str(a), Value::Str(b)) => Ok(text_cmp(a, b) == Ordering::Less),
        (Value::List(a), Value::List(b)) => lists_lt(a, b),
        _ => match (Num::of(left), Num::of(right)) {
            (Some(a), Some(b)) => Ok(a.lt(&b)),
            _ => Err(Crash),
        },
    }
}

fn lists_lt(left: &[Value], right: &[Value]) -> Result<bool, Crash> {
    match left.iter().zip(right).find(|(a, b)| !same_or_eq(a, b)) {
        Some((a, b)) => py_lt(a, b),
        None => Ok(left.len() < right.len()),
    }
}

/// `min(items)` for a non-empty list: the first item no later item is less than.
pub fn py_min(items: &[Value]) -> Result<&Value, Crash> {
    let mut best = items.first().ok_or(Crash)?;
    for item in &items[1..] {
        if py_lt(item, best)? {
            best = item;
        }
    }
    Ok(best)
}

#[derive(PartialEq)]
enum Family {
    Number,
    Text,
    Unorderable,
}

fn family(value: &Value) -> Family {
    match value {
        Value::Str(_) => Family::Text,
        Value::Null | Value::List(_) | Value::Dict(_) => Family::Unorderable,
        _ => Family::Number,
    }
}

/// Whether `sorted()` of distinct dict keys raises: with two or more keys, a `None` or a mix of
/// text and numbers always meets a comparison Python refuses, whatever order the sort tries.
pub fn keys_unsortable<'a>(keys: impl Iterator<Item = &'a Value>) -> bool {
    let families: Vec<Family> = keys.map(family).collect();
    families.len() >= 2
        && (families.contains(&Family::Unorderable) || families.iter().any(|f| *f != families[0]))
}

/// `sorted()` of items whose sort keys are distinct dict keys, stable, or the `TypeError` it
/// raises. NaN keys do not land where CPython's sort would put them.
pub fn sort_by_key<T: Clone>(items: &mut Vec<T>, key: impl Fn(&T) -> &Value) -> Result<(), Crash> {
    if keys_unsortable(items.iter().map(&key)) {
        return Err(Crash);
    }
    crate::pykeys::stable_sort(items, &|a: &T, b: &T| {
        py_lt(key(a), key(b)).unwrap_or(false)
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surrogates::placeholder;

    fn int(n: i64) -> Value {
        Value::Int(n.to_string())
    }

    #[test]
    fn str_and_repr_follow_python() {
        assert_eq!(py_str(&Value::Bool(true)), "True");
        assert_eq!(py_str(&Value::Null), "None");
        assert_eq!(py_str(&Value::Float(f64::NAN)), "nan");
        assert_eq!(py_str(&Value::Int("-0".into())), "0");
        let list = Value::List(vec![Value::Str("it's".into()), Value::Float(1.0)]);
        assert_eq!(py_str(&list), "[\"it's\", 1.0]");
        let dict = Value::Dict(vec![("a".into(), Value::Str("\u{7}".into()))]);
        assert_eq!(py_str(&dict), "{'a': '\\x07'}");
    }

    #[test]
    fn repr_writes_a_placeholder_as_its_surrogate() {
        let text: String = [placeholder(0xDC80)].iter().collect();
        assert_eq!(repr_text(&text), "'\\udc80'");
    }

    #[test]
    fn equality_crosses_number_types_and_sees_nan_identity_inside_lists() {
        assert!(py_eq(&int(1), &Value::Float(1.0)));
        assert!(py_eq(&int(1), &Value::Bool(true)));
        assert!(!py_eq(&Value::Float(f64::NAN), &Value::Float(f64::NAN)));
        let nan_list = Value::List(vec![Value::Float(f64::NAN)]);
        assert!(py_eq(&nan_list, &nan_list.clone()));
        assert!(!py_eq(&Value::Str("1".into()), &int(1)));
    }

    #[test]
    fn ordering_raises_across_types() {
        assert_eq!(py_lt(&int(1), &Value::Float(1.5)), Ok(true));
        assert_eq!(py_lt(&int(1), &Value::Str("a".into())), Err(Crash));
        assert_eq!(py_lt(&Value::Null, &Value::Null), Err(Crash));
        let short = Value::List(vec![int(1)]);
        let long = Value::List(vec![int(1), int(0)]);
        assert_eq!(py_lt(&short, &long), Ok(true));
        assert_eq!(py_min(&[int(3), int(2), Value::Float(2.0)]), Ok(&int(2)));
        assert_eq!(py_min(&[Value::Null]), Ok(&Value::Null));
        assert!(py_min(&[Value::Null, Value::Null]).is_err());
    }

    #[test]
    fn key_sorting_raises_only_for_mixed_or_none_keys() {
        let mut keys = vec![Value::Str("b".into()), Value::Str("a".into())];
        assert!(sort_by_key(&mut keys, |k| k).is_ok());
        assert_eq!(keys[0], Value::Str("a".into()));
        let mut mixed = vec![Value::Str("b".into()), int(1)];
        assert!(sort_by_key(&mut mixed, |k| k).is_err());
        let mut lone_none = vec![Value::Null];
        assert!(sort_by_key(&mut lone_none, |k| k).is_ok());
        let mut numbers = vec![Value::Float(2.5), Value::Bool(true), int(2)];
        assert!(sort_by_key(&mut numbers, |k| k).is_ok());
        assert_eq!(numbers[0], Value::Bool(true));
    }

    #[test]
    fn strip_removes_python_whitespace() {
        assert_eq!(strip("\u{1c} x \u{2028}"), "x");
    }
}
