use ctx_guard_common::pyjson::Value;
use ctx_guard_common::pykeys::Key;
use ctx_guard_common::pynum::{py_sum, Crash, Num};
use ctx_guard_common::pyobj::text_cmp;
use std::cmp::Ordering;

const NULL: Value = Value::Null;

/// `record.get(key)`, with a missing key read as `None`.
pub fn field<'a>(record: &'a Value, key: &str) -> &'a Value {
    record.get(key).unwrap_or(&NULL)
}

pub fn is_str(value: &Value, wanted: &str) -> bool {
    matches!(value, Value::Str(text) if text == wanted)
}

pub fn text(value: &str) -> Value {
    Value::Str(value.to_string())
}

pub fn count(value: usize) -> Value {
    Value::Int(value.to_string())
}

pub fn dict(pairs: Vec<(&str, Value)>) -> Value {
    Value::Dict(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// `a or b`: `a` when it is truthy.
pub fn or_else<'a>(value: &'a Value, fallback: &'a Value) -> &'a Value {
    if value.truthy() {
        value
    } else {
        fallback
    }
}

/// A Python number or the `TypeError` arithmetic on anything else raises.
pub fn number(value: &Value) -> Result<Num, Crash> {
    Num::of(value).ok_or(Crash)
}

/// `sum(values)` with Python's start of `0`.
pub fn sum_numbers(values: &[Value]) -> Result<Num, Crash> {
    let numbers = values.iter().map(number).collect::<Result<Vec<_>, _>>()?;
    py_sum(&numbers)
}

/// A dict key with the object Python keeps for it: the first one inserted.
#[derive(Clone)]
pub struct Keyed {
    pub key: Key,
    pub raw: Value,
}

impl Keyed {
    pub fn of(raw: &Value) -> Result<Keyed, Crash> {
        Ok(Keyed {
            key: Key::of(raw)?,
            raw: raw.clone(),
        })
    }
}

/// Insertion-ordered counts by a hashable key, like `defaultdict(int)`.
pub struct Counter<K> {
    pub items: Vec<(K, u64)>,
}

impl<K: PartialEq> Counter<K> {
    pub fn new() -> Self {
        Counter { items: Vec::new() }
    }

    pub fn add(&mut self, key: K) {
        match self.items.iter_mut().find(|(k, _)| *k == key) {
            Some((_, n)) => *n += 1,
            None => self.items.push((key, 1)),
        }
    }
}

/// `sorted(counts.items(), key=lambda item: (-item[1], item[0]))` for text keys.
pub fn most_common(items: &[(String, u64)]) -> Vec<(String, u64)> {
    let mut ranked = items.to_vec();
    ranked.sort_by(|a, b| match b.1.cmp(&a.1) {
        Ordering::Equal => text_cmp(&a.0, &b.0),
        other => other,
    });
    ranked
}
