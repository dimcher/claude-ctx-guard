use ctx_guard_common::config::{
    is_model_name, ConfigValue, ValueType, CHOICES, DEFAULTS, TYPES, VALIDATION,
};
use ctx_guard_common::pyint::{parse_float, PyInt};
use ctx_guard_common::pyjson::{py_float_repr, Value};
use std::cmp::Ordering;

/// A threshold value as Python holds it: an `int` of any size or a `float`.
#[derive(Clone, Debug, PartialEq)]
pub enum Num {
    Int(PyInt),
    Float(f64),
    Text(String),
}

impl std::fmt::Display for Num {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Num::Int(n) => write!(f, "{n}"),
            Num::Float(x) => f.write_str(&py_float_repr(*x)),
            Num::Text(text) => f.write_str(text),
        }
    }
}

impl Num {
    pub fn to_json(&self) -> Value {
        match self {
            Num::Int(n) => Value::Int(n.to_string()),
            Num::Float(x) => Value::Float(*x),
            Num::Text(text) => Value::Str(text.clone()),
        }
    }
}

pub fn key_names() -> Vec<&'static str> {
    DEFAULTS.iter().map(|(key, _)| *key).collect()
}

/// The idle-compact keys: the only ones the presets and the wizard cover.
const TUNING_KEYS: [&str; 4] = [
    "idle_compact_tokens",
    "idle_compact_ceiling",
    "idle_compact_cache_ratio",
    "idle_compact_wait",
];

pub fn tuning_key_names() -> Vec<&'static str> {
    key_names()
        .into_iter()
        .filter(|key| TUNING_KEYS.contains(key))
        .collect()
}

pub fn default_value(key: &str) -> Option<Num> {
    DEFAULTS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, value)| match value {
            ConfigValue::Int(i) => Num::Int(PyInt::from_i64(*i)),
            ConfigValue::Float(x) => Num::Float(*x),
            ConfigValue::Text(text) => Num::Text((*text).to_string()),
        })
}

pub fn value_type(key: &str) -> Option<ValueType> {
    TYPES.iter().find(|(k, _)| *k == key).map(|(_, t)| *t)
}

fn bounds(key: &str) -> Option<(f64, f64)> {
    VALIDATION
        .iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, lo, hi)| (*lo, *hi))
}

/// `TYPES[key](text)` on a string: `None` where Python raises `ValueError`.
pub fn cast_text(kind: ValueType, text: &str) -> Option<Num> {
    match kind {
        ValueType::Int => PyInt::parse(text).map(Num::Int),
        ValueType::Float => parse_float(text).map(Num::Float),
        ValueType::Choice | ValueType::Text => Some(Num::Text(text.to_string())),
    }
}

/// `json_number`: a JSON number cast to the key's type; `None` for anything Python skips.
pub fn json_number(kind: ValueType, raw: &Value) -> Option<Num> {
    match (kind, raw) {
        (ValueType::Int, Value::Int(digits)) => PyInt::parse(digits).map(Num::Int),
        (ValueType::Int, Value::Float(x)) => PyInt::from_f64_trunc(*x).map(Num::Int),
        (ValueType::Float, Value::Int(digits)) => PyInt::parse(digits)?.to_f64().map(Num::Float),
        (ValueType::Float, Value::Float(x)) => Some(Num::Float(*x)),
        (ValueType::Choice | ValueType::Text, Value::Str(text)) => Some(Num::Text(text.clone())),
        _ => None,
    }
}

fn below(value: &Num, limit: f64) -> bool {
    match value {
        Num::Int(n) => n.cmp_i64(limit as i64) == Ordering::Less,
        Num::Float(x) => *x < limit,
        Num::Text(_) => false,
    }
}

fn above(value: &Num, limit: f64) -> bool {
    match value {
        Num::Int(n) => n.cmp_i64(limit as i64) == Ordering::Greater,
        Num::Float(x) => *x > limit,
        Num::Text(_) => false,
    }
}

fn is_nan(value: &Num) -> bool {
    matches!(value, Num::Float(x) if x.is_nan())
}

fn at_least(value: &Num, limit: f64) -> bool {
    match value {
        Num::Int(n) => n.cmp_i64(limit as i64) != Ordering::Less,
        Num::Float(x) => *x >= limit,
        Num::Text(_) => true,
    }
}

fn at_most(value: &Num, limit: f64) -> bool {
    match value {
        Num::Int(n) => n.cmp_i64(limit as i64) != Ordering::Greater,
        Num::Float(x) => *x <= limit,
        Num::Text(_) => true,
    }
}

fn choices(key: &str) -> Option<&'static [&'static str]> {
    CHOICES
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, words)| *words)
}

fn is_choice(key: &str, value: &Num) -> bool {
    match (choices(key), value) {
        (Some(words), Num::Text(text)) => words.contains(&text.as_str()),
        _ => false,
    }
}

fn is_model_key(key: &str) -> bool {
    value_type(key) == Some(ValueType::Text)
}

fn is_model(value: &Num) -> bool {
    matches!(value, Num::Text(text) if is_model_name(text))
}

pub fn in_range(key: &str, value: &Num) -> bool {
    if choices(key).is_some() {
        return is_choice(key, value);
    }
    if is_model_key(key) {
        return is_model(value);
    }
    bounds(key).is_none_or(|(lo, hi)| at_least(value, lo) && at_most(value, hi))
}

fn bound_num(kind: ValueType, limit: f64) -> Num {
    match kind {
        ValueType::Int => Num::Int(PyInt::from_i64(limit as i64)),
        ValueType::Float => Num::Float(limit),
        ValueType::Choice | ValueType::Text => Num::Text(String::new()),
    }
}

/// `clamp`: Python's `max(lo, v)` then `min(hi, v)`, which keep the bound unless `v` is past it.
pub fn clamp(key: &str, kind: ValueType, value: Num) -> Num {
    let Some((lo, hi)) = bounds(key) else {
        return value;
    };
    let raised = if above(&value, lo) {
        value
    } else {
        bound_num(kind, lo)
    };
    if below(&raised, hi) {
        raised
    } else {
        bound_num(kind, hi)
    }
}

fn type_name(kind: ValueType) -> &'static str {
    match kind {
        ValueType::Int => "int",
        ValueType::Float => "float",
        ValueType::Choice | ValueType::Text => "str",
    }
}

fn unknown_key_message(key: &str) -> String {
    let mut names = key_names();
    names.sort_unstable();
    format!("Unknown key '{key}'. Valid keys: {}", names.join(", "))
}

fn choice_error(key: &str, value: &Num) -> Option<String> {
    let words = choices(key)?;
    (!is_choice(key, value))
        .then(|| format!("'{key}' must be one of {}, got '{value}'", words.join(", ")))
}

fn model_error(key: &str, value: &Num) -> Option<String> {
    (!is_model(value)).then(|| {
        format!("'{key}' must be a model name of letters, digits and . _ / - only, got '{value}'")
    })
}

fn range_error(key: &str, kind: ValueType, value: &Num) -> Option<String> {
    if choices(key).is_some() {
        return choice_error(key, value);
    }
    if is_model_key(key) {
        return model_error(key, value);
    }
    let (lo, hi) = bounds(key)?;
    if below(value, lo) {
        return Some(format!(
            "'{key}' must be >= {}, got {value}",
            bound_num(kind, lo)
        ));
    }
    if above(value, hi) {
        return Some(format!(
            "'{key}' must be <= {}, got {value}",
            bound_num(kind, hi)
        ));
    }
    None
}

/// `validate(key, value)`: the cast value, or the error text Python prints.
pub fn validate(key: &str, raw: &str) -> Result<Num, String> {
    let kind = value_type(key).ok_or_else(|| unknown_key_message(key))?;
    let value = cast_text(kind, raw)
        .ok_or_else(|| format!("'{key}' must be {}, got '{raw}'", type_name(kind)))?;
    if is_nan(&value) {
        return Err(format!("'{key}' must be a number, got '{raw}'"));
    }
    match range_error(key, kind, &value) {
        Some(message) => Err(message),
        None => Ok(value),
    }
}

/// The presets in Python's dict order; `balanced` is a copy of the defaults.
pub fn preset(name: &str) -> Option<Vec<(&'static str, Num)>> {
    let values: [f64; 4] = match name {
        "conservative" => [80000.0, 150000.0, 0.90, 600.0],
        "balanced" => [60000.0, 120000.0, 0.85, 300.0],
        "aggressive" => [40000.0, 80000.0, 0.75, 120.0],
        _ => return None,
    };
    let keys = tuning_key_names();
    Some(
        keys.iter()
            .zip(values)
            .map(|(key, number)| (*key, preset_num(key, number)))
            .collect(),
    )
}

fn preset_num(key: &str, number: f64) -> Num {
    bound_num(value_type(key).unwrap_or(ValueType::Int), number)
}

pub const PRESET_NAMES: [&str; 3] = ["aggressive", "balanced", "conservative"];

#[cfg(test)]
mod tests {
    use super::*;

    fn int(n: i64) -> Num {
        Num::Int(PyInt::from_i64(n))
    }

    #[test]
    fn validates_like_the_python_helper() {
        assert_eq!(validate("idle_compact_wait", " 45 "), Ok(int(45)));
        assert_eq!(
            validate("idle_compact_wait", "4.5"),
            Err("'idle_compact_wait' must be int, got '4.5'".into())
        );
        assert_eq!(
            validate("idle_compact_tokens", "5"),
            Err("'idle_compact_tokens' must be >= 10000, got 5".into())
        );
        assert_eq!(
            validate("idle_compact_cache_ratio", "2"),
            Err("'idle_compact_cache_ratio' must be <= 1.0, got 2.0".into())
        );
        assert_eq!(
            validate("idle_compact_cache_ratio", "nan"),
            Err("'idle_compact_cache_ratio' must be a number, got 'nan'".into())
        );
        assert_eq!(
            validate("nope", "1"),
            Err("Unknown key 'nope'. Valid keys: idle_compact_cache_ratio, idle_compact_ceiling, idle_compact_tokens, idle_compact_wait, recall_enabled, recall_max_chars, recall_max_snippets, recall_prompts, recall_scope, recall_tokenizer, recall_vector_model, recall_vectors".into())
        );
    }

    #[test]
    fn casts_json_numbers_like_python() {
        let int_kind = ValueType::Int;
        assert_eq!(
            json_number(int_kind, &Value::Float(65000.7)),
            Some(int(65000))
        );
        assert_eq!(json_number(int_kind, &Value::Float(f64::INFINITY)), None);
        assert_eq!(json_number(int_kind, &Value::Bool(true)), None);
        let huge = Value::Int("9".repeat(400));
        assert_eq!(json_number(ValueType::Float, &huge), None);
    }

    #[test]
    fn clamps_to_the_range() {
        let kind = ValueType::Int;
        assert_eq!(clamp("idle_compact_tokens", kind, int(5)), int(10000));
        assert_eq!(clamp("idle_compact_tokens", kind, int(900000)), int(200000));
        assert_eq!(clamp("idle_compact_tokens", kind, int(70000)), int(70000));
    }

    #[test]
    fn keeps_preset_order_and_types() {
        let conservative = preset("conservative").unwrap();
        let text: Vec<String> = conservative
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        assert_eq!(
            text,
            [
                "idle_compact_tokens=80000",
                "idle_compact_ceiling=150000",
                "idle_compact_cache_ratio=0.9",
                "idle_compact_wait=600"
            ]
        );
        assert!(preset("Balanced").is_none());
    }
}
