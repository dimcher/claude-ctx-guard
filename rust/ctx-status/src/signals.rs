//! The context signal ctxwarn writes: tokens, compactions, growth rate and when it was written.
use crate::pynum::{max_zero, num_of, Num, Py};
use crate::textfile::parse_json;
use ctx_guard_common::pyjson::Value;
use ctx_guard_common::state_dir;
use std::fs;
use std::path::PathBuf;

pub struct Signals {
    pub tokens: Value,
    pub compactions: Value,
    pub rate: Value,
    pub ts: Value,
}

fn signals_dir() -> PathBuf {
    state_dir().join("signals")
}

/// The shared file holds whichever session wrote last, so it is read only when the event names no session.
fn signal_path(key: Option<&str>) -> PathBuf {
    match key {
        Some(key) => signals_dir().join("sessions").join(format!("{key}.json")),
        None => signals_dir().join("ctxwarn.json"),
    }
}

/// The signal for this session, `None` when it cannot be read or parsed.
pub fn read_signals(key: Option<&str>) -> Py<Option<Signals>> {
    let Ok(bytes) = fs::read(signal_path(key)) else {
        return Ok(None);
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(None);
    };
    Ok(parse_json(&text)?.as_ref().and_then(signals_of))
}

fn field(data: &Value, key: &str) -> Value {
    data.get(key)
        .cloned()
        .unwrap_or(Value::Int("0".to_string()))
}

/// A missing growth, or one that is not an object, reads as a rate of 0.
fn growth_rate(data: &Value) -> Value {
    match data.get("growth") {
        Some(growth @ Value::Dict(_)) => field(growth, "rate_per_turn"),
        _ => Value::Int("0".to_string()),
    }
}

fn signals_of(data: &Value) -> Option<Signals> {
    let Value::Dict(_) = data else {
        return None;
    };
    Some(Signals {
        tokens: field(data, "tokens"),
        compactions: field(data, "compactions"),
        rate: growth_rate(data),
        ts: field(data, "ts"),
    })
}

/// Seconds since the signal was written, or `None` when it carries no timestamp.
pub fn staleness(ts: Option<&Value>, now: f64) -> Py<Option<Num>> {
    match ts {
        Some(ts) if ts.truthy() => Ok(Some(max_zero(now - num_of(ts)?.to_f64()))),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pynum::Stop;
    use ctx_guard_common::pyjson::parse;

    fn signals(json: &str) -> Option<Signals> {
        signals_of(&parse(json).ok().unwrap())
    }

    #[test]
    fn missing_fields_default_to_zero() {
        let read = signals("{}").unwrap();
        assert!(!read.tokens.truthy() && !read.rate.truthy() && !read.ts.truthy());
    }

    #[test]
    fn non_object_data_is_no_data() {
        assert!(signals("[]").is_none());
        assert!(signals("null").is_none());
    }

    #[test]
    fn non_object_growth_is_a_zero_rate() {
        let read = signals(r#"{"tokens": 5, "growth": null}"#).unwrap();
        assert!(!read.rate.truthy() && read.tokens.truthy());
    }

    #[test]
    fn a_session_reads_only_its_own_file() {
        assert!(signal_path(Some("abc")).ends_with("sessions/abc.json"));
        assert!(signal_path(None).ends_with("ctxwarn.json"));
    }

    #[test]
    fn staleness_needs_a_number_timestamp() {
        assert_eq!(staleness(None, 10.0), Ok(None));
        assert_eq!(staleness(Some(&Value::Int("0".into())), 10.0), Ok(None));
        assert_eq!(
            staleness(Some(&Value::Int("4".into())), 10.0),
            Ok(Some(Num::Float(6.0)))
        );
        assert_eq!(
            staleness(Some(&Value::Int("40".into())), 10.0),
            Ok(Some(Num::Int(0)))
        );
        assert_eq!(staleness(Some(&Value::Str("x".into())), 10.0), Err(Stop));
    }
}
