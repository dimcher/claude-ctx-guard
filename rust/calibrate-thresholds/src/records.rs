use ctx_guard_common::pyjson::Value;
use ctx_guard_common::pykeys::{Key, Norm};
use ctx_guard_common::pynum::{Crash, Num};

/// Decisions logged by idle-compact that say nothing about where the threshold should sit.
pub const NOT_A_DECISION: [&str; 8] = [
    "would-send",
    "compact-missed",
    "compact-unconfirmed",
    "paused-after-misses",
    "worker-error",
    "worker-error-after-send",
    "worker-lost",
    "already-handled",
];
const SNAPSHOT_SOURCES: [&str; 2] = ["session-snapshot", "stop-hook"];
const NULL: Value = Value::Null;

/// `record.get(key)`, with a missing key read as `None`.
pub fn field<'a>(record: &'a Value, key: &str) -> &'a Value {
    record.get(key).unwrap_or(&NULL)
}

/// `value in frozenset(names)`: hashing a list or a dict raises `TypeError`.
pub fn in_names(value: &Value, names: &[&str]) -> Result<bool, Crash> {
    match value {
        Value::List(_) | Value::Dict(_) => Err(Crash),
        Value::Str(text) => Ok(names.contains(&text.as_str())),
        _ => Ok(false),
    }
}

pub fn is_str(value: &Value, wanted: &str) -> bool {
    matches!(value, Value::Str(text) if text == wanted)
}

/// `record.get("tokens", 0)`, which a usable record always holds as a real number.
pub fn tokens(record: &Value) -> Num {
    record
        .get("tokens")
        .and_then(Num::of)
        .unwrap_or(Num::small(0))
}

fn has_real_tokens(record: &Value) -> bool {
    matches!(record.get("tokens"), Some(Value::Int(_) | Value::Float(_)))
}

/// Snapshot records carry no decision context, and a record without a numeric token count has
/// nothing to learn from.
fn is_usable(record: &Value) -> Result<bool, Crash> {
    if !has_real_tokens(record) {
        return Ok(false);
    }
    Ok(!in_names(field(record, "source"), &SNAPSHOT_SOURCES)?)
}

/// The usable records of one working directory, in the order the directory first appeared.
pub struct Project {
    pub key: Key,
    pub records: Vec<Value>,
}

fn cwd_key(record: &Value) -> Result<Key, Crash> {
    let unknown = Value::Str("unknown".to_string());
    Key::of(record.get("cwd").unwrap_or(&unknown))
}

fn add_to_project(projects: &mut Vec<Project>, key: Key, record: &Value) {
    match projects.iter_mut().find(|p| p.key.norm == key.norm) {
        Some(project) => project.records.push(record.clone()),
        None => projects.push(Project {
            key,
            records: vec![record.clone()],
        }),
    }
}

/// `defaultdict(list)` of usable records by `cwd`.
pub fn by_project(outcomes: &[Value]) -> Result<Vec<Project>, Crash> {
    let mut projects = Vec::new();
    for record in outcomes {
        if is_usable(record)? {
            let key = cwd_key(record)?;
            add_to_project(&mut projects, key, record);
        }
    }
    Ok(projects)
}

/// `previous_calibrated.get(project)`: the file's keys are all text, so only a text key matches.
pub fn previous_entry<'a>(previous: &'a [(String, Value)], key: &Key) -> Option<&'a Value> {
    match &key.norm {
        Norm::Str(text) => previous.iter().find(|(k, _)| k == text).map(|(_, v)| v),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ctx_guard_common::pytext::loads;

    fn record(text: &str) -> Value {
        loads(text).unwrap().unwrap()
    }

    #[test]
    fn usable_needs_real_tokens_and_a_decision_source() {
        assert!(is_usable(&record(r#"{"tokens": 5}"#)).unwrap());
        assert!(!is_usable(&record(r#"{"tokens": true}"#)).unwrap());
        assert!(!is_usable(&record(r#"{"tokens": 5, "source": "stop-hook"}"#)).unwrap());
        assert!(is_usable(&record(r#"{"tokens": 5, "source": "stop-hook "}"#)).unwrap());
        assert!(is_usable(&record(r#"{"tokens": 5, "source": []}"#)).is_err());
        assert!(!is_usable(&record(r#"{"tokens": "5", "source": []}"#)).unwrap());
    }

    #[test]
    fn projects_merge_one_and_true_and_reject_list_cwds() {
        let outcomes = vec![
            record(r#"{"tokens": 1, "cwd": 1}"#),
            record(r#"{"tokens": 1, "cwd": true}"#),
            record(r#"{"tokens": 1}"#),
        ];
        let projects = by_project(&outcomes).unwrap();
        assert_eq!(projects.len(), 2);
        assert_eq!(projects[0].key.text, "1");
        assert_eq!(projects[0].records.len(), 2);
        assert_eq!(projects[1].key.text, "unknown");
        assert!(by_project(&[record(r#"{"tokens": 1, "cwd": [1]}"#)]).is_err());
    }
}
