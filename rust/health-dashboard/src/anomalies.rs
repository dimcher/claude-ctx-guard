use crate::hooks::is_error_entry;
use crate::py::{count, dict, field, is_str, or_else, text, Keyed};
use ctx_guard_common::pyjson::Value;
use ctx_guard_common::pykeys::stable_sort;
use ctx_guard_common::pynum::{Crash, Num};
use ctx_guard_common::pyobj::{py_str, sort_by_key};

const RAPID_COMPACT_SECONDS: i64 = 600;
const RECENT_ENTRIES_PER_HOOK: usize = 10;
const RECENT_ERRORS_ALERT: usize = 3;

pub struct Anomaly {
    pub kind: &'static str,
    pub count: usize,
    pub description: String,
}

impl Anomaly {
    pub fn value(&self) -> Value {
        dict(vec![
            ("type", text(self.kind)),
            ("count", count(self.count)),
            ("description", text(&self.description)),
        ])
    }
}

/// `entry.get(key, "?")` as an f-string prints it.
fn shown(entry: &Value, key: &str) -> String {
    entry.get(key).map_or_else(|| "?".to_string(), py_str)
}

fn group(groups: &mut Vec<(Keyed, Vec<Value>)>, key: Keyed) -> &mut Vec<Value> {
    let index = match groups.iter().position(|(k, _)| k.key.norm == key.key.norm) {
        Some(index) => index,
        None => {
            groups.push((key, Vec::new()));
            groups.len() - 1
        }
    };
    &mut groups[index].1
}

fn sent_session(entry: &Value) -> Value {
    let unknown = text("unknown");
    let tty = or_else(field(entry, "tty"), &unknown).clone();
    or_else(field(entry, "session_id"), &tty).clone()
}

fn compact_times_by_session(entries: &[Value]) -> Result<Vec<(Keyed, Vec<Value>)>, Crash> {
    let mut times = Vec::new();
    for entry in entries
        .iter()
        .filter(|e| is_str(field(e, "result"), "sent"))
    {
        let key = Keyed::of(&sent_session(entry))?;
        group(&mut times, key).push(field(entry, "ts").clone());
    }
    Ok(times)
}

fn rapid_in(times: &[Value]) -> Result<usize, Crash> {
    let mut sorted = times
        .iter()
        .map(|t| Num::of(t).ok_or(Crash))
        .collect::<Result<Vec<_>, _>>()?;
    stable_sort(&mut sorted, &|a: &Num, b: &Num| a.lt(b));
    let mut rapid = 0;
    for pair in sorted.windows(2) {
        if pair[1]
            .sub(&pair[0])?
            .lt(&Num::small(RAPID_COMPACT_SECONDS))
        {
            rapid += 1;
        }
    }
    Ok(rapid)
}

fn count_rapid_compacts(entries: &[Value]) -> Result<usize, Crash> {
    let mut rapid = 0;
    for (_, times) in compact_times_by_session(entries)? {
        rapid += rapid_in(&times)?;
    }
    Ok(rapid)
}

fn rapid_anomaly(entries: &[Value]) -> Result<Option<Anomaly>, Crash> {
    let rapid = count_rapid_compacts(entries)?;
    Ok((rapid > 0).then(|| Anomaly {
        kind: "rapid_recompact",
        count: rapid,
        description: format!(
            "{rapid} compacts occurred within 10 minutes of a previous compact. Cooldown may be insufficient."
        ),
    }))
}

fn with_event<'a>(entries: &'a [Value], events: &[&str]) -> Vec<&'a Value> {
    entries
        .iter()
        .filter(|e| events.iter().any(|name| is_str(field(e, "event"), name)))
        .collect()
}

fn budget_anomaly(entries: &[Value]) -> Option<Anomaly> {
    let exceeded = entries
        .iter()
        .filter(|e| {
            field(e, "budget_exceeded").truthy()
                || is_str(field(e, "event"), "time_budget_exceeded")
        })
        .count();
    (exceeded > 0).then(|| Anomaly {
        kind: "time_budget_exceeded",
        count: exceeded,
        description: format!(
            "{exceeded} hook invocations exceeded their time budget. Check log for details."
        ),
    })
}

fn shrink_anomaly(entries: &[Value]) -> Option<Anomaly> {
    let failures = with_event(entries, &["shrink_failed"]).len();
    (failures > 0).then(|| Anomaly {
        kind: "shrink_failure",
        count: failures,
        description: format!(
            "{failures} image shrink operations failed. Check ~/.claude/scripts/bin/shrink."
        ),
    })
}

fn budget_error_anomaly(entries: &[Value]) -> Option<Anomaly> {
    let errors = with_event(entries, &["bash_error", "mcp_error"]);
    let last = errors.last()?;
    Some(Anomaly {
        kind: "budget_hook_error",
        count: errors.len(),
        description: format!(
            "{} bash-budget/output-budget runs failed open. The last error: {}",
            errors.len(),
            shown(last, "error")
        ),
    })
}

fn trim_anomaly(entries: &[Value]) -> Option<Anomaly> {
    let not_honored = with_event(entries, &["trim_not_honored"]);
    let last = not_honored.last()?;
    Some(Anomaly {
        kind: "bash_trim_not_honored",
        count: not_honored.len(),
        description: format!(
            "Claude Code {} ignored bash-budget's trimmed output. context-guard wraps Bash again for that version.",
            shown(last, "version")
        ),
    })
}

fn recent_entries_by_hook(entries: &[Value]) -> Result<Vec<(Keyed, Vec<Value>)>, Crash> {
    let mut recent = Vec::new();
    let unnamed = text("?");
    for entry in entries {
        let key = Keyed::of(or_else(field(entry, "hook"), &unnamed))?;
        group(&mut recent, key).push(entry.clone());
    }
    for (_, rows) in recent.iter_mut() {
        let keep_from = rows.len().saturating_sub(RECENT_ENTRIES_PER_HOOK);
        rows.drain(..keep_from);
    }
    Ok(recent)
}

#[derive(Clone)]
struct Failing {
    hook: Keyed,
    errors: usize,
    rows: usize,
    last_error: String,
}

/// Hooks with three or more errors among their last ten log lines.
fn failing_hooks(entries: &[Value]) -> Result<Vec<Failing>, Crash> {
    let mut failing = Vec::new();
    for (hook, rows) in recent_entries_by_hook(entries)? {
        let errors: Vec<&Value> = rows.iter().filter(|r| is_error_entry(r)).collect();
        if errors.len() >= RECENT_ERRORS_ALERT {
            failing.push(Failing {
                last_error: errors
                    .last()
                    .map_or_else(String::new, |e| shown(e, "error")),
                errors: errors.len(),
                rows: rows.len(),
                hook,
            });
        }
    }
    Ok(failing)
}

fn failing_hook_anomalies(entries: &[Value]) -> Result<Vec<Anomaly>, Crash> {
    let mut failing = failing_hooks(entries)?;
    sort_by_key(&mut failing, |f| &f.hook.raw)?;
    Ok(failing
        .into_iter()
        .map(|f| Anomaly {
            kind: "hook_failing",
            count: f.errors,
            description: format!(
                "{}: {} of its last {} log lines are errors, so it may be doing nothing. The last error: {}",
                py_str(&f.hook.raw),
                f.errors,
                f.rows,
                f.last_error
            ),
        })
        .collect())
}

/// Patterns that warrant investigation.
pub fn detect_anomalies(entries: &[Value]) -> Result<Vec<Anomaly>, Crash> {
    let mut anomalies: Vec<Anomaly> = rapid_anomaly(entries)?.into_iter().collect();
    anomalies.extend(budget_anomaly(entries));
    anomalies.extend(shrink_anomaly(entries));
    anomalies.extend(budget_error_anomaly(entries));
    anomalies.extend(trim_anomaly(entries));
    anomalies.extend(failing_hook_anomalies(entries)?);
    Ok(anomalies)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ctx_guard_common::pytext::loads;

    fn entries(lines: &[String]) -> Vec<Value> {
        lines.iter().map(|l| loads(l).unwrap().unwrap()).collect()
    }

    #[test]
    fn rapid_compacts_count_gaps_under_ten_minutes_per_session() {
        let rows = entries(&[
            r#"{"result": "sent", "ts": 1000, "session_id": "a"}"#.into(),
            r#"{"result": "sent", "ts": 1500, "session_id": "a"}"#.into(),
            r#"{"result": "sent", "ts": 1200, "tty": "b"}"#.into(),
            r#"{"result": "sent", "ts": 2200, "session_id": "a"}"#.into(),
        ]);
        assert_eq!(count_rapid_compacts(&rows), Ok(1));
    }

    #[test]
    fn a_hook_fails_with_three_errors_in_its_last_ten_lines() {
        let mut lines: Vec<String> = (0..3)
            .map(|n| format!(r#"{{"hook": "h", "result": "error", "error": "e{n}"}}"#))
            .collect();
        lines.extend((0..7).map(|_| r#"{"hook": "h", "result": "ok"}"#.to_string()));
        let anomalies = failing_hook_anomalies(&entries(&lines)).unwrap();
        assert_eq!(anomalies.len(), 1);
        assert!(anomalies[0].description.ends_with("The last error: e2"));
        lines.push(r#"{"hook": "h", "result": "ok"}"#.to_string());
        assert!(failing_hook_anomalies(&entries(&lines)).unwrap().is_empty());
    }

    #[test]
    fn failing_hooks_of_mixed_key_types_raise_on_sort() {
        let mut lines = Vec::new();
        for hook in ["\"h\"", "1"] {
            for _ in 0..3 {
                lines.push(format!(r#"{{"hook": {hook}, "result": "error"}}"#));
            }
        }
        assert!(failing_hook_anomalies(&entries(&lines)).is_err());
    }
}
