use crate::py::{count, dict, field, sum_numbers, text};
use ctx_guard_common::pyfmt::fixed;
use ctx_guard_common::pyjson::Value;
use ctx_guard_common::pynum::Crash;

pub struct Sessions {
    pub total: usize,
    pub compacted: usize,
    pub compact_rate: String,
    pub avg_tokens: Option<String>,
}

fn compacted_count(outcomes: &[Value]) -> usize {
    outcomes
        .iter()
        .filter(|o| field(o, "compacted").truthy())
        .count()
}

/// `round(sum(tokens) / max(1, len(tokens)))` over the truthy tokens, or `None` without any.
fn average_tokens(outcomes: &[Value]) -> Result<Option<String>, Crash> {
    let tokens: Vec<Value> = outcomes
        .iter()
        .map(|o| field(o, "tokens"))
        .filter(|t| t.truthy())
        .cloned()
        .collect();
    if tokens.is_empty() {
        return Ok(None);
    }
    let mean = sum_numbers(&tokens)?.div_count(tokens.len())?;
    let rounded = ctx_guard_common::pynum::Num::Float(mean).round()?;
    Ok(Some(rounded.to_string()))
}

/// The session summary, or `None` when no outcome is recorded.
pub fn session_summary(outcomes: &[Value]) -> Result<Option<Sessions>, Crash> {
    if outcomes.is_empty() {
        return Ok(None);
    }
    let compacted = compacted_count(outcomes);
    let rate = compacted as f64 / outcomes.len() as f64 * 100.0;
    Ok(Some(Sessions {
        total: outcomes.len(),
        compacted,
        compact_rate: format!("{}%", fixed(rate, 0)),
        avg_tokens: average_tokens(outcomes)?,
    }))
}

pub fn sessions_value(sessions: &Option<Sessions>) -> Value {
    match sessions {
        None => dict(vec![("total_sessions", count(0))]),
        Some(s) => dict(vec![
            ("total_sessions", count(s.total)),
            ("compacted_sessions", count(s.compacted)),
            ("compact_rate", text(&s.compact_rate)),
            (
                "avg_tokens",
                s.avg_tokens
                    .as_ref()
                    .map_or(Value::Null, |n| Value::Int(n.clone())),
            ),
        ]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ctx_guard_common::pytext::loads;

    fn rows(lines: &[&str]) -> Vec<Value> {
        lines.iter().map(|l| loads(l).unwrap().unwrap()).collect()
    }

    #[test]
    fn the_average_rounds_half_to_even_over_truthy_tokens() {
        let outcomes = rows(&[r#"{"tokens": 1}"#, r#"{"tokens": 0}"#, r#"{"tokens": 4}"#]);
        assert_eq!(average_tokens(&outcomes).unwrap().as_deref(), Some("2"));
        assert!(average_tokens(&rows(&[r#"{"tokens": "x"}"#])).is_err());
        assert!(average_tokens(&rows(&[r#"{"tokens": Infinity}"#])).is_err());
    }

    #[test]
    fn the_rate_is_a_whole_percent() {
        let outcomes = rows(&[r#"{"compacted": true}"#, "{}", "{}"]);
        let summary = session_summary(&outcomes).unwrap().unwrap();
        assert_eq!(summary.compact_rate, "33%");
    }
}
