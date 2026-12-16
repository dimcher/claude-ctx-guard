use crate::calibrate::Calibrated;
use ctx_guard_common::pyjson::Value;
use ctx_guard_common::pykeys::Norm;
use ctx_guard_common::pynum::Crash;
use ctx_guard_common::pyobj::{py_eq, sort_by_key};

/// Only the values that change what idle-compact does; counts and medians move on every run.
const LOGGED_KEYS: [&str; 2] = ["compact_threshold", "ceiling"];

/// A project key from either side, with the value Python sorts it by and its JSON key text.
#[derive(Clone)]
struct ProjectKey {
    norm: Norm,
    value: Value,
    text: String,
}

fn key_value(norm: &Norm, text: &str) -> Value {
    match norm {
        Norm::Str(s) => Value::Str(s.clone()),
        Norm::Int(_) if text == "true" || text == "false" => Value::Bool(text == "true"),
        Norm::Int(digits) => Value::Int(digits.clone()),
        Norm::Float(bits) => Value::Float(f64::from_bits(*bits)),
        Norm::NaN => Value::Float(f64::NAN),
        Norm::None => Value::Null,
    }
}

fn previous_keys(previous: &[(String, Value)]) -> Vec<ProjectKey> {
    previous
        .iter()
        .map(|(k, _)| ProjectKey {
            norm: Norm::Str(k.clone()),
            value: Value::Str(k.clone()),
            text: k.clone(),
        })
        .collect()
}

/// `sorted(set(previous) | set(calibrated))`.
fn all_keys(
    previous: &[(String, Value)],
    calibrated: &[Calibrated],
) -> Result<Vec<ProjectKey>, Crash> {
    let mut keys = previous_keys(previous);
    for entry in calibrated {
        if !keys.iter().any(|k| k.norm == entry.key.norm) {
            keys.push(ProjectKey {
                norm: entry.key.norm.clone(),
                value: key_value(&entry.key.norm, &entry.key.text),
                text: entry.key.text.clone(),
            });
        }
    }
    sort_by_key(&mut keys, |k| &k.value)?;
    Ok(keys)
}

fn before_values(previous: &[(String, Value)], key: &ProjectKey) -> Option<Value> {
    match &key.norm {
        Norm::Str(text) => previous
            .iter()
            .find(|(k, _)| k == text)
            .map(|(_, v)| v.clone()),
        _ => None,
    }
}

fn after_values(calibrated: &[Calibrated], key: &ProjectKey) -> Option<Value> {
    calibrated
        .iter()
        .find(|c| c.key.norm == key.norm)
        .map(crate::save::entry_value)
}

fn get_or_none(entry: &Option<Value>, key: &str) -> Value {
    match entry {
        Some(dict @ Value::Dict(_)) => dict.get(key).cloned().unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

/// `{key: [old, new]}` for each logged value that differs.
fn project_changes(before: &Option<Value>, after: &Option<Value>) -> Vec<(String, Value)> {
    LOGGED_KEYS
        .iter()
        .filter_map(|key| {
            let (old, new) = (get_or_none(before, key), get_or_none(after, key));
            (!py_eq(&old, &new)).then(|| (key.to_string(), Value::List(vec![old, new])))
        })
        .collect()
}

/// Per project, each value that moved: `{cwd: {key: [old, new]}}`.
pub fn changed_values(
    previous: &[(String, Value)],
    calibrated: &[Calibrated],
) -> Result<Vec<(String, Value)>, Crash> {
    let mut changes = Vec::new();
    for key in all_keys(previous, calibrated)? {
        let moved = project_changes(
            &before_values(previous, &key),
            &after_values(calibrated, &key),
        );
        if !moved.is_empty() {
            changes.push((key.text, Value::Dict(moved)));
        }
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ctx_guard_common::bigint::BigInt;
    use ctx_guard_common::pykeys::Key;

    fn entry(key: Value, threshold: i64) -> Calibrated {
        Calibrated {
            key: Key::of(&key).unwrap(),
            compact_threshold: BigInt::from_i64(threshold),
            ceiling: BigInt::from_i64(threshold * 2),
            median_tokens: BigInt::from_i64(0),
            median_regret: Value::Null,
            session_count: 5,
            calibrated_at: 0.0,
        }
    }

    fn previous(threshold: Value) -> Vec<(String, Value)> {
        vec![(
            "/p".into(),
            Value::Dict(vec![
                ("compact_threshold".into(), threshold),
                ("ceiling".into(), Value::Float(200000.0)),
            ]),
        )]
    }

    #[test]
    fn equal_numbers_of_different_types_do_not_count_as_moved() {
        let calibrated = vec![entry(Value::Str("/p".into()), 100000)];
        let changes = changed_values(&previous(Value::Int("100000".into())), &calibrated).unwrap();
        assert!(changes.is_empty());
        let changes = changed_values(&previous(Value::Int("90000".into())), &calibrated).unwrap();
        assert_eq!(changes.len(), 1);
    }

    #[test]
    fn a_number_key_next_to_a_text_key_raises() {
        let calibrated = vec![entry(Value::Int("1".into()), 100000)];
        assert!(changed_values(&previous(Value::Null), &calibrated).is_err());
        assert_eq!(changed_values(&[], &calibrated).unwrap().len(), 1);
    }
}
