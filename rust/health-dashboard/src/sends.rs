use crate::py::{count, dict, field, is_str, most_common, number, text, Counter};
use ctx_guard_common::pyfmt::round_float;
use ctx_guard_common::pyjson::Value;
use ctx_guard_common::pykeys::{Key, Norm};
use ctx_guard_common::pynum::{py_max, Crash, Num};
use ctx_guard_common::pyobj::{py_str, sort_by_key};

const SEND_RESULTS: [&str; 10] = [
    "sent",
    "compact-confirmed",
    "compact-missed",
    "compact-unconfirmed",
    "screen-not-safe",
    "session-gone",
    "paused",
    "paused-after-misses",
    "would-send",
    "activity-during-wait",
];
const OUTCOME_ERROR_DECISIONS: [&str; 2] = ["worker-error", "worker-error-after-send"];
const NON_WORKER_RESULTS: [&str; 9] = [
    "needs-compact",
    "skipped",
    "skipped-cache",
    "skipped-low-gain",
    "queued",
    "already-handled",
    "no-tty",
    "cache-wait-candidate",
    "error",
];
const TOP_BUSY_MATCHES: usize = 3;

/// An idle-compact log line with a text result.
struct IdleEntry<'a> {
    entry: &'a Value,
    result: &'a str,
}

pub struct Sends {
    pub results: Vec<(String, u64)>,
    pub worker_errors: Vec<(String, u64)>,
    pub refusal_reasons: Vec<(String, u64)>,
    pub top_busy_matches: Vec<(String, u64)>,
    pub top_other_results: Vec<(String, u64)>,
    pub confirm_rate: Option<f64>,
    pub median_seconds: Option<Num>,
    pub max_seconds: Option<Num>,
    pub note: Option<String>,
}

fn idle_entries(entries: &[Value]) -> Vec<IdleEntry<'_>> {
    entries
        .iter()
        .filter(|e| is_str(field(e, "hook"), "idle-compact"))
        .filter_map(|entry| match field(entry, "result") {
            Value::Str(result) => Some(IdleEntry { entry, result }),
            _ => None,
        })
        .collect()
}

/// paused-after-misses is also logged at decision time, without a tty; only the worker's line
/// has one.
fn is_worker_result(idle: &IdleEntry) -> bool {
    idle.result != "paused-after-misses" || idle.entry.get("tty").is_some()
}

fn other_result_counts(idle: &[IdleEntry]) -> Vec<(String, u64)> {
    let mut texts = Counter::new();
    idle.iter()
        .filter(|e| !SEND_RESULTS.contains(&e.result) && !NON_WORKER_RESULTS.contains(&e.result))
        .for_each(|e| texts.add(e.result.to_string()));
    texts.items
}

fn count_send_results(idle: &[IdleEntry], others: &[(String, u64)]) -> Vec<(String, u64)> {
    let mut counts: Vec<(String, u64)> = SEND_RESULTS.iter().map(|n| (n.to_string(), 0)).collect();
    for e in idle.iter().filter(|e| is_worker_result(e)) {
        if let Some((_, n)) = counts.iter_mut().find(|(name, _)| name == e.result) {
            *n += 1;
        }
    }
    counts.push(("other".to_string(), others.iter().map(|(_, n)| n).sum()));
    counts
}

fn count_worker_errors(outcomes: &[Value]) -> Vec<(String, u64)> {
    OUTCOME_ERROR_DECISIONS
        .iter()
        .map(|name| {
            let n = outcomes
                .iter()
                .filter(|o| is_str(field(o, "decision"), name))
                .count();
            (name.to_string(), n as u64)
        })
        .collect()
}

fn refusals<'a, 'b>(idle: &'b [IdleEntry<'a>]) -> impl Iterator<Item = &'b IdleEntry<'a>> {
    idle.iter().filter(|e| e.result == "screen-not-safe")
}

fn refusal_reasons(idle: &[IdleEntry]) -> Vec<(String, u64)> {
    let mut reasons = Counter::new();
    let unknown = text("unknown");
    for e in refusals(idle) {
        let check = field(e.entry, "failed_check");
        reasons.add(py_str(if check.truthy() { check } else { &unknown }));
    }
    most_common(&reasons.items)
}

fn top_busy_matches(idle: &[IdleEntry]) -> Vec<(String, u64)> {
    let mut texts = Counter::new();
    for e in refusals(idle) {
        let busy = field(e.entry, "busy_match");
        if busy.truthy() {
            texts.add(py_str(busy));
        }
    }
    top(most_common(&texts.items))
}

fn top(mut ranked: Vec<(String, u64)>) -> Vec<(String, u64)> {
    ranked.truncate(TOP_BUSY_MATCHES);
    ranked
}

/// `max(0.0, x)`: `x` when it is above zero, else the float `0.0`.
fn not_below_zero(x: Num) -> Num {
    if x.gt(&Num::Float(0.0)) {
        x
    } else {
        Num::Float(0.0)
    }
}

fn take_sent(last_sent: &mut Vec<(Norm, Num)>, session: &Norm) -> Option<Num> {
    let index = last_sent.iter().position(|(k, _)| k == session)?;
    Some(last_sent.remove(index).1)
}

fn record_sent(last_sent: &mut Vec<(Norm, Num)>, session: Norm, ts: Num) {
    match last_sent.iter_mut().find(|(k, _)| *k == session) {
        Some(slot) => slot.1 = ts,
        None => last_sent.push((session, ts)),
    }
}

const ZERO_TS: Value = Value::Bool(false);

fn sorted_by_ts<'a, 'b>(idle: &'b [IdleEntry<'a>]) -> Result<Vec<&'b IdleEntry<'a>>, Crash> {
    let mut ordered: Vec<&IdleEntry> = idle.iter().collect();
    sort_by_key(&mut ordered, |e| e.entry.get("ts").unwrap_or(&ZERO_TS))?;
    Ok(ordered)
}

fn ts_of(entry: &Value) -> Result<Num, Crash> {
    number(entry.get("ts").unwrap_or(&Value::Int("0".to_string())))
}

/// Per confirmed compact, the seconds since the latest earlier sent line of the same session.
fn seconds_from_sent_to_confirmed(idle: &[IdleEntry]) -> Result<Vec<Num>, Crash> {
    let mut last_sent: Vec<(Norm, Num)> = Vec::new();
    let mut seconds = Vec::new();
    for e in sorted_by_ts(idle)? {
        let session = field(e.entry, "session_id");
        if e.result == "sent" {
            record_sent(&mut last_sent, Key::of(session)?.norm, ts_of(e.entry)?);
        } else if e.result == "compact-confirmed" {
            if let Some(sent_at) = take_sent(&mut last_sent, &Key::of(session)?.norm) {
                seconds.push(not_below_zero(ts_of(e.entry)?.sub(&sent_at)?));
            }
        }
    }
    Ok(seconds)
}

fn halve(total: &Num) -> Result<Num, Crash> {
    Ok(Num::Float(total.div_count(2)?))
}

/// `statistics.median`: the middle item, or the mean of the two middle items.
fn median(seconds: &[Num]) -> Result<Num, Crash> {
    let mut sorted = seconds.to_vec();
    ctx_guard_common::pykeys::stable_sort(&mut sorted, &|a: &Num, b: &Num| a.lt(b));
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        return Ok(sorted[middle].clone());
    }
    halve(&sorted[middle - 1].add(&sorted[middle])?)
}

fn largest(seconds: &[Num]) -> Option<Num> {
    py_max(seconds).map(|i| seconds[i].clone())
}

fn zero_send_note(sent: u64, refused: u64, reasons: &[(String, u64)]) -> Option<String> {
    if sent > 0 || refused == 0 {
        return None;
    }
    let (reason, count) = reasons.first()?;
    let plural = if refused == 1 { "" } else { "s" };
    Some(format!(
        "No compact was sent, but the screen check refused {refused} time{plural}. Biggest reason: {reason} ({count} of {refused})."
    ))
}

fn result_count(results: &[(String, u64)], name: &str) -> u64 {
    results
        .iter()
        .find(|(n, _)| n == name)
        .map_or(0, |(_, c)| *c)
}

pub fn idle_compact_sends(entries: &[Value], outcomes: &[Value]) -> Result<Sends, Crash> {
    let idle = idle_entries(entries);
    let others = other_result_counts(&idle);
    let results = count_send_results(&idle, &others);
    let reasons = refusal_reasons(&idle);
    let sent = result_count(&results, "sent");
    let seconds = seconds_from_sent_to_confirmed(&idle)?;
    let median_seconds = match seconds.is_empty() {
        true => None,
        false => Some(median(&seconds)?.round_tenths()),
    };
    Ok(Sends {
        note: zero_send_note(sent, result_count(&results, "screen-not-safe"), &reasons),
        worker_errors: count_worker_errors(outcomes),
        top_busy_matches: top_busy_matches(&idle),
        top_other_results: top(most_common(&others)),
        confirm_rate: (sent > 0).then(|| round_float(seconds.len() as f64 / sent as f64, 3)),
        median_seconds,
        max_seconds: largest(&seconds).map(|n| n.round_tenths()),
        refusal_reasons: reasons,
        results,
    })
}

fn counts_value(counts: &[(String, u64)]) -> Value {
    Value::Dict(
        counts
            .iter()
            .map(|(k, n)| (k.clone(), count(*n as usize)))
            .collect(),
    )
}

fn ranked_value(ranked: &[(String, u64)]) -> Value {
    Value::List(
        ranked
            .iter()
            .map(|(t, n)| dict(vec![("text", text(t)), ("count", count(*n as usize))]))
            .collect(),
    )
}

fn optional(value: &Option<Num>) -> Value {
    value.as_ref().map_or(Value::Null, Num::to_value)
}

impl Sends {
    pub fn value(&self) -> Value {
        dict(vec![
            ("results", counts_value(&self.results)),
            ("worker_errors", counts_value(&self.worker_errors)),
            ("refusal_reasons", counts_value(&self.refusal_reasons)),
            ("top_busy_matches", ranked_value(&self.top_busy_matches)),
            ("top_other_results", ranked_value(&self.top_other_results)),
            (
                "confirm_rate",
                self.confirm_rate.map_or(Value::Null, Value::Float),
            ),
            ("median_seconds_to_confirm", optional(&self.median_seconds)),
            ("max_seconds_to_confirm", optional(&self.max_seconds)),
            ("note", self.note.as_deref().map_or(Value::Null, text)),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nums(values: &[f64]) -> Vec<Num> {
        values.iter().map(|v| Num::Float(*v)).collect()
    }

    #[test]
    fn the_median_averages_the_two_middle_items() {
        assert_eq!(median(&nums(&[3.0, 1.0, 2.0])).unwrap().text(), "2.0");
        assert_eq!(median(&nums(&[4.0, 1.0, 2.0, 3.0])).unwrap().text(), "2.5");
        assert_eq!(
            median(&[Num::small(3), Num::small(1), Num::small(2)])
                .unwrap()
                .text(),
            "2"
        );
    }

    #[test]
    fn the_note_shows_only_when_nothing_was_sent_but_refusals_were() {
        let reasons = vec![("busy".to_string(), 2)];
        assert_eq!(zero_send_note(1, 2, &reasons), None);
        assert_eq!(zero_send_note(0, 0, &reasons), None);
        assert_eq!(
            zero_send_note(0, 1, &reasons).unwrap(),
            "No compact was sent, but the screen check refused 1 time. Biggest reason: busy (2 of 1)."
        );
    }

    #[test]
    fn a_negative_gap_counts_as_zero_seconds() {
        assert_eq!(not_below_zero(Num::small(-4)).text(), "0.0");
        assert_eq!(not_below_zero(Num::small(4)).text(), "4");
        assert_eq!(not_below_zero(Num::Float(f64::NAN)).text(), "0.0");
    }
}
