//! The context signal ctxwarn writes: tokens, compactions, growth rate and when it was written.
use crate::pynum::{max_zero, num_of, Num, Py, Stop};
use crate::textfile::parse_json;
use ctx_guard_common::pyjson::Value;
use ctx_guard_common::state_dir;
use ctx_guard_common::textmode::decode_locale;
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

fn signal_path(key: Option<&str>) -> PathBuf {
    let session = key.map(|k| signals_dir().join("sessions").join(format!("{k}.json")));
    match session {
        Some(path) if path.is_file() => path,
        _ => signals_dir().join("ctxwarn.json"),
    }
}

/// The signal for this session, `None` when it cannot be read or parsed.
pub fn read_signals(key: Option<&str>) -> Py<Option<Signals>> {
    let Ok(bytes) = fs::read(signal_path(key)) else {
        return Ok(None);
    };
    let Some(text) = decode_locale(&bytes) else {
        return Ok(None);
    };
    match parse_json(&text)? {
        Some(data) => signals_of(&data).map(Some),
        None => Ok(None),
    }
}

fn field(data: &Value, key: &str) -> Value {
    data.get(key)
        .cloned()
        .unwrap_or(Value::Int("0".to_string()))
}

fn signals_of(data: &Value) -> Py<Signals> {
    let Value::Dict(_) = data else {
        return Err(Stop);
    };
    let growth = data
        .get("growth")
        .cloned()
        .unwrap_or(Value::Dict(Vec::new()));
    let Value::Dict(_) = growth else {
        return Err(Stop);
    };
    Ok(Signals {
        tokens: field(data, "tokens"),
        compactions: field(data, "compactions"),
        rate: field(&growth, "rate_per_turn"),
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
    use ctx_guard_common::pyjson::parse;

    fn signals(json: &str) -> Py<Signals> {
        signals_of(&parse(json).ok().unwrap())
    }

    #[test]
    fn missing_fields_default_to_zero() {
        let read = signals("{}").unwrap();
        assert!(!read.tokens.truthy() && !read.rate.truthy() && !read.ts.truthy());
    }

    #[test]
    fn non_object_data_or_growth_stops() {
        assert!(signals("[]").is_err());
        assert!(signals(r#"{"growth": null}"#).is_err());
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
