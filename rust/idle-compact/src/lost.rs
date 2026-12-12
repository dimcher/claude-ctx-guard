use crate::outcome::{from_kwargs, outcomes_path, record_session_outcome};
use crate::settings::longest_wait_seconds;
use crate::state::locked;
use crate::transcript::TAIL_BYTES;
use crate::worker::confirm_seconds;
use ctx_guard_common::{now_secs, parse_lenient, read_tail};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

const LOST_MARGIN_SECONDS: f64 = 600.0;
const LOST_LOOKBACK_SECONDS: f64 = 7.0 * 24.0 * 3600.0;
const LOST_DECISION: &str = "worker-lost";

type Record = Map<String, Value>;

/// Age past which no worker can still be alive: its longest idle wait, its confirm window and a margin.
fn lost_after_seconds() -> f64 {
    longest_wait_seconds() as f64 + confirm_seconds() + LOST_MARGIN_SECONDS
}

fn read_outcome_records() -> Vec<Record> {
    let text = read_tail(&outcomes_path(), TAIL_BYTES);
    text.split('\n')
        .filter(|line| !line.is_empty())
        .filter_map(|line| match parse_lenient(line) {
            Some(Value::Object(record)) => Some(record),
            _ => None,
        })
        .collect()
}

fn outcome_session(record: &Record) -> Option<String> {
    record
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

fn would_compact(record: &Record) -> bool {
    record.get("would_compact") == Some(&Value::Bool(true))
}

fn is_pending_outcome(record: &Record) -> bool {
    record.get("compacted") == Some(&Value::Null) && would_compact(record)
}

fn is_worker_outcome(record: &Record) -> bool {
    matches!(record.get("compacted"), Some(value) if !value.is_null())
        && would_compact(record)
        && record.get("decision") != Some(&json!("regret"))
}

/// Indexes of pending records no later worker outcome of the same session has answered, oldest first.
fn unclosed_pending_indexes(records: &[Record]) -> Vec<usize> {
    let mut pending: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, record) in records.iter().enumerate() {
        let Some(session_id) = outcome_session(record) else {
            continue;
        };
        if is_pending_outcome(record) {
            pending.entry(session_id).or_default().push(index);
        } else if is_worker_outcome(record) {
            if let Some(open) = pending.get_mut(&session_id).filter(|open| !open.is_empty()) {
                open.remove(0);
            }
        }
    }
    let mut indexes: Vec<usize> = pending.into_values().flatten().collect();
    indexes.sort_unstable();
    indexes
}

fn is_lost_age(record: &Record, now: f64) -> bool {
    match record.get("ts") {
        Some(Value::Number(ts)) => ts.as_f64().is_some_and(|ts| {
            let age = now - ts;
            age < LOST_LOOKBACK_SECONDS && age > lost_after_seconds()
        }),
        _ => false,
    }
}

fn lost_outcomes() -> Vec<Record> {
    let records = read_outcome_records();
    let now = now_secs();
    unclosed_pending_indexes(&records)
        .into_iter()
        .filter(|&index| is_lost_age(&records[index], now))
        .map(|index| records[index].clone())
        .collect()
}

fn close_lost_outcome(record: &Record) {
    let tokens = record.get("tokens").cloned().unwrap_or(Value::Null);
    record_session_outcome(&from_kwargs(
        record,
        tokens,
        json!(false),
        Some(LOST_DECISION),
    ));
}

pub fn close_lost_outcomes() {
    if lost_outcomes().is_empty() {
        return;
    }
    let _ = locked(|| {
        lost_outcomes().iter().for_each(close_lost_outcome);
        Ok(())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(value: Value) -> Record {
        value.as_object().cloned().unwrap_or_default()
    }

    fn pending(session: &str) -> Record {
        record(json!({"session_id": session, "compacted": null, "would_compact": true}))
    }

    fn answered(session: &str) -> Record {
        record(json!({"session_id": session, "compacted": false, "would_compact": true}))
    }

    #[test]
    fn a_worker_outcome_closes_the_oldest_pending_of_its_session() {
        let records = vec![pending("a"), pending("b"), answered("a"), pending("a")];
        assert_eq!(unclosed_pending_indexes(&records), vec![1, 3]);
    }

    #[test]
    fn a_regret_record_answers_nothing() {
        let regret = record(
            json!({"session_id": "a", "compacted": true, "would_compact": true, "decision": "regret"}),
        );
        assert_eq!(unclosed_pending_indexes(&[pending("a"), regret]), vec![0]);
    }

    #[test]
    fn skipped_records_and_records_without_a_session_close_nothing() {
        let skipped =
            record(json!({"session_id": "a", "compacted": false, "would_compact": false}));
        let anonymous = record(json!({"compacted": null, "would_compact": true}));
        assert_eq!(
            unclosed_pending_indexes(&[pending("a"), skipped, anonymous]),
            vec![0]
        );
    }
}
