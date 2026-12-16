use crate::py::{count, dict, field, is_str, Keyed};
use ctx_guard_common::pyfmt::round_float;
use ctx_guard_common::pyjson::Value;
use ctx_guard_common::pykeys::stable_sort;
use ctx_guard_common::pynum::{Crash, Num};
use ctx_guard_common::pyobj::py_str;

/// One hook's log lines: result counts in first-seen order, errors and elapsed times.
pub struct HookStats {
    pub hook: Keyed,
    pub results: Vec<(Keyed, u64)>,
    errors: u64,
    times: Vec<Value>,
}

/// The per-hook numbers the report shows.
pub struct HookReport {
    pub hook: Keyed,
    pub invocations: u64,
    pub results: Vec<(Keyed, u64)>,
    pub error_rate: f64,
    pub timing: Option<[Num; 3]>,
}

pub fn is_error_entry(entry: &Value) -> bool {
    let event = entry.get("event").map_or(String::new(), py_str);
    is_str(field(entry, "result"), "error") || event.ends_with("_error")
}

fn result_of(entry: &Value) -> Value {
    let unknown = Value::Str("unknown".to_string());
    match entry.get("result") {
        Some(result) => result.clone(),
        None => entry.get("event").cloned().unwrap_or(unknown),
    }
}

fn hook_of(entry: &Value) -> Value {
    entry
        .get("hook")
        .cloned()
        .unwrap_or_else(|| Value::Str("unknown".to_string()))
}

fn stats_for(stats: &mut Vec<HookStats>, hook: Keyed) -> &mut HookStats {
    let index = match stats.iter().position(|s| s.hook.key.norm == hook.key.norm) {
        Some(index) => index,
        None => {
            stats.push(HookStats {
                hook,
                results: Vec::new(),
                errors: 0,
                times: Vec::new(),
            });
            stats.len() - 1
        }
    };
    &mut stats[index]
}

fn count_result(results: &mut Vec<(Keyed, u64)>, result: Keyed) {
    match results
        .iter_mut()
        .find(|(k, _)| k.key.norm == result.key.norm)
    {
        Some((_, n)) => *n += 1,
        None => results.push((result, 1)),
    }
}

/// Execution statistics per hook.
pub fn hook_stats(entries: &[Value]) -> Result<Vec<HookStats>, Crash> {
    let mut stats = Vec::new();
    for entry in entries {
        let hook = Keyed::of(&hook_of(entry))?;
        let result = Keyed::of(&result_of(entry))?;
        let slot = stats_for(&mut stats, hook);
        count_result(&mut slot.results, result);
        slot.errors += is_error_entry(entry) as u64;
        match field(entry, "elapsed_ms") {
            Value::Null => {}
            elapsed => slot.times.push(elapsed.clone()),
        }
    }
    Ok(stats)
}

/// `round(percentile(times, p), 1)` for p50, p95 and p99. `round()` of anything but a number
/// raises, and sorting a number with anything else does too, so one non-number is enough.
fn timing(times: &[Value]) -> Result<Option<[Num; 3]>, Crash> {
    if times.is_empty() {
        return Ok(None);
    }
    let mut sorted = times
        .iter()
        .map(|t| Num::of(t).ok_or(Crash))
        .collect::<Result<Vec<_>, _>>()?;
    stable_sort(&mut sorted, &|a: &Num, b: &Num| a.lt(b));
    let pick = |p: usize| sorted[(sorted.len() * p / 100).min(sorted.len() - 1)].round_tenths();
    Ok(Some([pick(50), pick(95), pick(99)]))
}

fn report_for(stats: HookStats) -> Result<HookReport, Crash> {
    let invocations: u64 = stats.results.iter().map(|(_, n)| n).sum();
    let rate = stats.errors as f64 / invocations.max(1) as f64;
    Ok(HookReport {
        timing: timing(&stats.times)?,
        hook: stats.hook,
        invocations,
        results: stats.results,
        error_rate: round_float(rate, 3),
    })
}

pub fn hook_reports(entries: &[Value]) -> Result<Vec<HookReport>, Crash> {
    hook_stats(entries)?.into_iter().map(report_for).collect()
}

fn timing_value(timing: &Option<[Num; 3]>) -> Value {
    match timing {
        None => Value::Null,
        Some([p50, p95, p99]) => dict(vec![
            ("p50_ms", p50.to_value()),
            ("p95_ms", p95.to_value()),
            ("p99_ms", p99.to_value()),
        ]),
    }
}

fn results_value(results: &[(Keyed, u64)]) -> Value {
    Value::Dict(
        results
            .iter()
            .map(|(k, n)| (k.key.text.clone(), count(*n as usize)))
            .collect(),
    )
}

pub fn hooks_value(reports: &[HookReport]) -> Value {
    Value::Dict(
        reports
            .iter()
            .map(|r| {
                let entry = dict(vec![
                    ("invocations", count(r.invocations as usize)),
                    ("results", results_value(&r.results)),
                    ("error_rate", Value::Float(r.error_rate)),
                    ("timing", timing_value(&r.timing)),
                ]);
                (r.hook.key.text.clone(), entry)
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ctx_guard_common::pytext::loads;

    fn entries(lines: &[&str]) -> Vec<Value> {
        lines.iter().map(|l| loads(l).unwrap().unwrap()).collect()
    }

    #[test]
    fn errors_come_from_the_result_or_an_error_event() {
        let rows = entries(&[
            r#"{"result": "error"}"#,
            r#"{"event": "bash_error"}"#,
            r#"{"event": ["x_error"]}"#,
            r#"{"result": "ok"}"#,
        ]);
        let flags: Vec<bool> = rows.iter().map(is_error_entry).collect();
        assert_eq!(flags, vec![true, true, false, false]);
    }

    #[test]
    fn percentiles_index_by_floor_and_round_to_tenths() {
        let times: Vec<Value> = (1..=10).map(|n| Value::Float(n as f64 + 0.25)).collect();
        let [p50, p95, p99] = timing(&times).unwrap().unwrap();
        assert_eq!(p50.text(), "6.2");
        assert_eq!(p95.text(), "10.2");
        assert_eq!(p99.text(), "10.2");
        assert!(timing(&[Value::Str("1".into())]).is_err());
        assert_eq!(
            timing(&[Value::Bool(true)]).unwrap().unwrap()[0].text(),
            "1"
        );
    }

    #[test]
    fn hooks_one_and_true_share_a_row_and_lists_raise() {
        let rows = entries(&[
            r#"{"hook": 1, "result": "a"}"#,
            r#"{"hook": true, "result": "a"}"#,
        ]);
        let stats = hook_stats(&rows).unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].results[0].1, 2);
        assert!(hook_stats(&entries(&[r#"{"hook": []}"#])).is_err());
    }
}
