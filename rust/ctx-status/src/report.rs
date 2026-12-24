//! The status text, line by line, in the order the Python hook writes it.
use crate::health::{confidence_score, error_percent, hook_health, Health};
use crate::outcomes::{idle_stats, last_compact, recent_decisions, IdleStats};
use crate::pynum::{num_of, Num, Py};
use crate::pystr::{int_text, py_str};
use crate::signals::{read_signals, staleness, Signals};
use crate::textfile::{read_text, Text};
use crate::version::read_version;
use ctx_guard_common::pyjson::Value;
use ctx_guard_common::state_dir;

pub struct Inputs {
    pub version: String,
    pub signals: Option<Signals>,
    pub health: Health,
    pub staleness: Option<Num>,
    pub outcomes: Text,
    pub verbose: bool,
    pub now: f64,
}

pub fn gather(key: Option<&str>, verbose: bool, now: f64) -> Py<Inputs> {
    let signals = read_signals(key)?;
    let version = read_version();
    let health = hook_health(&read_text(&state_dir().join("log.jsonl"))?)?;
    let staleness = staleness(signals.as_ref().map(|s| &s.ts), now)?;
    let outcomes = read_text(&state_dir().join("session-outcomes.jsonl"))?;
    Ok(Inputs {
        version,
        signals,
        health,
        staleness,
        outcomes,
        verbose,
        now,
    })
}

fn staleness_text(staleness: Option<Num>) -> Py<String> {
    let Some(age) = staleness else {
        return Ok("no signal".to_string());
    };
    if age.below(60) {
        return Ok(format!("{}s ago", age.int()?));
    }
    let minutes = age.floor_div(60).int()?;
    if minutes < 60 {
        return Ok(format!("{minutes}m ago"));
    }
    Ok(format!("{}h ago", minutes.div_euclid(60)))
}

fn confidence_text(score: i64) -> String {
    let label = match score {
        90.. => "high",
        70.. => "medium",
        _ => "low",
    };
    format!("{score}% ({label})")
}

fn header(inputs: &Inputs) -> Py<Vec<String>> {
    let score = confidence_score(&inputs.health, inputs.staleness);
    Ok(vec![
        format!("**claude-ctx-guard {}**", inputs.version),
        format!(
            "Confidence: {} · Signal: {}",
            confidence_text(score),
            staleness_text(inputs.staleness)?
        ),
    ])
}

fn present(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| !matches!(v, Value::Null))
}

fn context_line(signals: Option<&Signals>) -> Py<String> {
    let Some(tokens) = present(signals.map(|s| &s.tokens)) else {
        return Ok("Context: no data for this session yet (run a prompt first)".to_string());
    };
    let mut line = format!(
        "Context: {}k tokens",
        num_of(tokens)?.floor_div(1000).text()
    );
    let rate = &signals.expect("tokens come from signals").rate;
    if rate.truthy() {
        line.push_str(&format!(" (+~{}/turn)", int_text(rate)?));
    }
    Ok(line)
}

fn compactions_line(signals: Option<&Signals>) -> Option<String> {
    present(signals.map(|s| &s.compactions)).map(|c| format!("Compactions: {}", py_str(c)))
}

fn hooks_line(health: &Health) -> String {
    let failing: Vec<String> = health
        .iter()
        .filter(|(_, c)| c.errors > 0 && c.total >= 3)
        .map(|(hook, c)| format!("{hook} ({}/{})", c.errors, c.total))
        .collect();
    if failing.is_empty() {
        return "Hooks: all healthy".to_string();
    }
    format!("Hooks: {} have errors", failing.join(", "))
}

fn outcomes_text(inputs: &Inputs) -> Option<&str> {
    match &inputs.outcomes {
        Text::Read(text) => Some(text),
        Text::Unreadable => None,
    }
}

fn last_compact_line(inputs: &Inputs) -> Py<Option<String>> {
    let Some(last) = last_compact(outcomes_text(inputs), inputs.now)? else {
        return Ok(None);
    };
    Ok(Some(format!(
        "Last compact: {}, {}k → {}k tokens ({}% saved)",
        last.age,
        last.pre.floor_div(1000).text(),
        last.post.floor_div(1000).text(),
        last.pct
    )))
}

fn idle_extras(stats: &IdleStats) -> String {
    let mut extras = Vec::new();
    if stats.lost > 0 {
        extras.push(format!("{} lost", stats.lost));
    }
    if stats.errors > 0 {
        extras.push(format!("{} errors", stats.errors));
    }
    match extras.is_empty() {
        true => String::new(),
        false => format!(", {}", extras.join(", ")),
    }
}

fn idle_line(stats: &IdleStats, verbose: bool) -> Option<String> {
    let has_problem = stats.lost > 0 || stats.errors > 0;
    if !(verbose || has_problem) || stats.total == 0 {
        return None;
    }
    let rate = stats.compacted as f64 / stats.total as f64 * 100.0;
    Some(format!(
        "Idle-compact: {}/{} compacted ({rate:.0}%){}",
        stats.compacted,
        stats.total,
        idle_extras(stats)
    ))
}

fn per_hook_lines(health: &Health) -> Vec<String> {
    let rows = health.iter().map(|(hook, c)| {
        let pct = error_percent(c);
        format!(
            "  {hook}: {} calls, {} errors ({pct:.1}%)",
            c.total, c.errors
        )
    });
    [
        "".to_string(),
        "**Per-hook (last 200 invocations):**".to_string(),
    ]
    .into_iter()
    .chain(rows)
    .collect()
}

fn decision_lines(inputs: &Inputs) -> Py<Vec<String>> {
    let mut lines = vec![
        String::new(),
        "**Recent idle-compact decisions (last 5):**".to_string(),
    ];
    match outcomes_text(inputs) {
        None => lines.push("  Could not read session-outcomes.jsonl".to_string()),
        Some(text) => {
            let recent = recent_decisions(text, inputs.now)?;
            if recent.is_empty() {
                lines.push("  No recent idle-compact decisions recorded".to_string());
            }
            lines.extend(recent);
        }
    }
    Ok(lines)
}

pub fn status_text(inputs: &Inputs) -> Py<String> {
    let idle = idle_stats(outcomes_text(inputs))?;
    let signals = inputs.signals.as_ref();
    let mut lines = header(inputs)?;
    lines.push(context_line(signals)?);
    lines.extend(compactions_line(signals));
    lines.push(hooks_line(&inputs.health));
    lines.extend(last_compact_line(inputs)?);
    lines.extend(idle_line(&idle, inputs.verbose));
    if inputs.verbose {
        lines.extend(per_hook_lines(&inputs.health));
        lines.extend(decision_lines(inputs)?);
    }
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staleness_text_matches_python_units() {
        assert_eq!(staleness_text(None).unwrap(), "no signal");
        assert_eq!(staleness_text(Some(Num::Int(0))).unwrap(), "0s ago");
        assert_eq!(staleness_text(Some(Num::Float(59.9))).unwrap(), "59s ago");
        assert_eq!(staleness_text(Some(Num::Float(3599.0))).unwrap(), "59m ago");
        assert_eq!(staleness_text(Some(Num::Float(7300.0))).unwrap(), "2h ago");
        assert!(staleness_text(Some(Num::Float(f64::INFINITY))).is_err());
    }

    #[test]
    fn confidence_labels_follow_thresholds() {
        assert_eq!(confidence_text(90), "90% (high)");
        assert_eq!(confidence_text(70), "70% (medium)");
        assert_eq!(confidence_text(65), "65% (low)");
    }

    fn signals(tokens: Value, rate: Value) -> Signals {
        let zero = Value::Int("0".into());
        Signals {
            tokens,
            compactions: zero.clone(),
            rate,
            ts: zero,
        }
    }

    #[test]
    fn context_line_uses_python_division_and_int() {
        let float = signals(Value::Float(12345.0), Value::Str(" 7 ".into()));
        assert_eq!(
            context_line(Some(&float)).unwrap(),
            "Context: 12.0k tokens (+~7/turn)"
        );
        let none = signals(Value::Null, Value::Int("0".into()));
        assert_eq!(
            context_line(Some(&none)).unwrap(),
            "Context: no data for this session yet (run a prompt first)"
        );
        let bad_rate = signals(Value::Int("5".into()), Value::List(vec![Value::Null]));
        assert!(context_line(Some(&bad_rate)).is_err());
        let bad_tokens = signals(Value::Str("5".into()), Value::Int("0".into()));
        assert!(context_line(Some(&bad_tokens)).is_err());
    }
}
