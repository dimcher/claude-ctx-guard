use crate::bigint::BigInt;
use crate::num::Num;
use crate::Crash;
use ctx_guard_common::pyjson::Value;

/// A number as read (`raw`, for output) and as Python computes with it (`num`).
#[derive(Clone)]
pub struct Numeric {
    pub num: Num,
    pub raw: Value,
}

/// `isinstance(value, (int, float))`.
pub fn numeric(value: &Value) -> Option<Numeric> {
    Num::of(value).map(|num| Numeric {
        num,
        raw: value.clone(),
    })
}

pub fn numeric_opt(value: Option<&Value>) -> Option<Numeric> {
    value.and_then(numeric)
}

/// A number computed by the dashboard rather than read.
pub fn computed(num: Num) -> Numeric {
    Numeric {
        raw: num.to_value(),
        num,
    }
}

/// `record.get(key)`; a record that is not a dict has no `.get` and raises.
pub fn field<'a>(record: &'a Value, key: &str) -> Result<Option<&'a Value>, Crash> {
    match record {
        Value::Dict(_) => Ok(record.get(key)),
        _ => Err(Crash),
    }
}

pub fn field_or(record: &Value, key: &str, default: Value) -> Result<Value, Crash> {
    Ok(field(record, key)?.cloned().unwrap_or(default))
}

pub fn text(value: &str) -> Value {
    Value::Str(value.to_string())
}

pub fn int(value: &BigInt) -> Value {
    Value::Int(value.to_string())
}

pub fn count(value: usize) -> Value {
    Value::Int(value.to_string())
}

pub fn dict(pairs: Vec<(&str, Value)>) -> Value {
    Value::Dict(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

pub fn is_str(value: &Value, wanted: &str) -> bool {
    matches!(value, Value::Str(text) if text == wanted)
}

/// `_short_session_id`: the first 12 characters; a truthy id that is not a string raises.
pub fn short_id(session_id: &Value) -> Result<String, Crash> {
    match session_id {
        Value::Str(text) => Ok(text.chars().take(12).collect()),
        _ => Err(Crash),
    }
}

/// Replaces the value of `key` in a dict built by the dashboard, keeping its place.
pub fn set_key(pairs: &mut [(String, Value)], key: &str, value: Value) {
    if let Some(slot) = pairs.iter_mut().find(|(k, _)| k == key) {
        slot.1 = value;
    }
}

pub fn get_key_mut<'a>(pairs: &'a mut [(String, Value)], key: &str) -> Option<&'a mut Value> {
    pairs.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
}
