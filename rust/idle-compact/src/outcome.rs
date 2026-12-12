//! Appends session outcome records to `session-outcomes.jsonl`, the training data for calibrate-thresholds.
use ctx_guard_common::{now_secs, state_dir};
use serde_json::{json, Map, Value};
use std::path::PathBuf;

use crate::pyfmt::truthy;

pub fn outcomes_path() -> PathBuf {
    state_dir().join("session-outcomes.jsonl")
}

#[derive(Default)]
pub struct Outcome {
    pub tokens: Value,
    pub compacted: Value,
    pub threshold: Option<Value>,
    pub ceiling: Option<Value>,
    pub threshold_source: Option<Value>,
    pub would_compact: Option<bool>,
    pub decision: Option<String>,
    pub regret: Option<f64>,
    pub cwd: Option<Value>,
    pub session_id: Option<Value>,
    pub post_tokens: Option<Value>,
}

fn current_dir_text() -> Value {
    json!(std::env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default())
}

fn cwd_value(cwd: &Option<Value>) -> Value {
    match cwd {
        Some(value) if truthy(value) => value.clone(),
        _ => current_dir_text(),
    }
}

fn insert_optional(record: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        record.insert(key.into(), value);
    }
}

fn record_of(outcome: &Outcome) -> Value {
    let mut record = Map::new();
    record.insert("ts".into(), json!(now_secs()));
    record.insert("tokens".into(), outcome.tokens.clone());
    record.insert("compacted".into(), outcome.compacted.clone());
    record.insert("cwd".into(), cwd_value(&outcome.cwd));
    insert_optional(&mut record, "threshold", outcome.threshold.clone());
    insert_optional(&mut record, "ceiling", outcome.ceiling.clone());
    insert_optional(
        &mut record,
        "threshold_source",
        outcome.threshold_source.clone(),
    );
    insert_optional(
        &mut record,
        "would_compact",
        outcome.would_compact.map(Value::Bool),
    );
    insert_optional(
        &mut record,
        "decision",
        outcome.decision.clone().map(Value::String),
    );
    insert_optional(&mut record, "regret", outcome.regret.map(|r| json!(r)));
    insert_optional(&mut record, "session_id", outcome.session_id.clone());
    insert_optional(&mut record, "post_tokens", outcome.post_tokens.clone());
    Value::Object(record)
}

fn append(outcome: &Outcome) -> std::io::Result<()> {
    ctx_guard_common::logfile::append_line(
        &outcomes_path(),
        &ctx_guard_common::pyjson::py_dumps(&record_of(outcome)),
    )
}

pub fn record_session_outcome(outcome: &Outcome) {
    let _ = append(outcome);
}

pub fn non_null(map: &Map<String, Value>, key: &str) -> Option<Value> {
    map.get(key).filter(|value| !value.is_null()).cloned()
}

pub fn from_kwargs(
    kwargs: &Map<String, Value>,
    tokens: Value,
    compacted: Value,
    decision: Option<&str>,
) -> Outcome {
    Outcome {
        tokens,
        compacted,
        threshold: non_null(kwargs, "threshold"),
        ceiling: non_null(kwargs, "ceiling"),
        threshold_source: non_null(kwargs, "threshold_source"),
        would_compact: Some(true),
        decision: decision.map(str::to_string),
        regret: None,
        cwd: non_null(kwargs, "cwd"),
        session_id: non_null(kwargs, "session_id"),
        post_tokens: non_null(kwargs, "post_tokens"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Outcome {
        Outcome {
            tokens: json!(5),
            compacted: Value::Null,
            ..Outcome::default()
        }
    }

    #[test]
    fn record_has_core_fields_and_skips_unset_ones() {
        let record = record_of(&sample());
        let keys: Vec<&String> = record
            .as_object()
            .map(|m| m.keys().collect())
            .unwrap_or_default();
        assert!(keys
            .iter()
            .all(|k| ["ts", "tokens", "compacted", "cwd"].contains(&k.as_str())));
        assert_eq!(record["compacted"], Value::Null);
    }

    #[test]
    fn falsy_cwd_falls_back_to_the_current_directory() {
        let outcome = Outcome {
            cwd: Some(json!("")),
            ..sample()
        };
        assert_eq!(record_of(&outcome)["cwd"], current_dir_text());
    }

    #[test]
    fn kwargs_with_null_values_are_left_out() {
        let kwargs = json!({"threshold": 60000, "cwd": null})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let outcome = from_kwargs(&kwargs, json!(1), json!(false), Some("sent"));
        let record = record_of(&outcome);
        assert_eq!(record["threshold"], json!(60000));
        assert!(record.get("session_id").is_none());
        assert_eq!(record["decision"], json!("sent"));
    }
}
