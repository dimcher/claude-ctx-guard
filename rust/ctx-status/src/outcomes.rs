//! What idle-compact recorded in session-outcomes.jsonl: decision counts, the last compact with
//! its token savings, and the newest decisions.
use crate::pynum::{int_of_float, num_of, Num, Py};
use crate::pystr::py_str;
use crate::textfile::{entry, last, lines};
use ctx_guard_common::pyjson::Value;

const STATS_WINDOW_LINES: usize = 50;
const RECENT_DECISIONS: usize = 5;

#[derive(Default)]
pub struct IdleStats {
    pub total: u64,
    pub compacted: u64,
    pub skipped: u64,
    pub lost: u64,
    pub errors: u64,
}

pub struct LastCompact {
    pub age: String,
    pub pre: Num,
    pub post: Num,
    pub pct: i128,
}

fn is_str(value: Option<&Value>, expected: &str) -> bool {
    matches!(value, Some(Value::Str(text)) if text == expected)
}

fn truthy(found: &Value, key: &str) -> bool {
    found.get(key).is_some_and(Value::truthy)
}

fn is_idle_entry(found: &Value) -> bool {
    is_str(found.get("hook"), "idle-compact") || found.get("decision").is_some()
}

fn idle_entry(line: &str) -> Option<Py<Value>> {
    match entry(line) {
        Ok(Some(found)) if is_idle_entry(&found) => Some(Ok(found)),
        Ok(_) => None,
        Err(stop) => Some(Err(stop)),
    }
}

fn tally(stats: &mut IdleStats, found: &Value) {
    let decision = found.get("decision");
    if is_str(decision, "regret") {
        return;
    }
    stats.total += 1;
    if truthy(found, "compacted") {
        stats.compacted += 1;
    } else if is_str(decision, "worker-lost") {
        stats.lost += 1;
    } else if is_str(decision, "worker-error") || is_str(decision, "worker-error-after-send") {
        stats.errors += 1;
    } else {
        stats.skipped += 1;
    }
}

pub fn idle_stats(text: Option<&str>) -> Py<IdleStats> {
    let mut stats = IdleStats::default();
    if let Some(text) = text {
        let all = lines(text);
        for found in last(&all, STATS_WINDOW_LINES)
            .iter()
            .filter_map(|l| idle_entry(l))
        {
            tally(&mut stats, &found?);
        }
    }
    Ok(stats)
}

fn age_secs(ts: &Value, now: f64) -> Py<i128> {
    int_of_float(now - num_of(ts)?.to_f64())
}

fn compact_age(age: i128) -> String {
    match age {
        age if age < 60 => format!("{age}s ago"),
        age if age < 3600 => format!("{}m ago", age.div_euclid(60)),
        age => format!("{}h ago", age.div_euclid(3600)),
    }
}

fn saved_percent(pre: Num, post: Num) -> Py<i128> {
    let saved = pre.sub(post)?;
    if !pre.is_positive() {
        return Ok(0);
    }
    int_of_float(saved.true_div(pre) * 100.0)
}

fn compact_of(found: &Value, now: f64) -> Py<Option<LastCompact>> {
    let fields = (
        found.get("tokens"),
        found.get("post_tokens"),
        found.get("ts"),
    );
    let (Some(pre), Some(post), Some(ts)) = fields else {
        return Ok(None);
    };
    if !(truthy(found, "compacted") && pre.truthy() && post.truthy() && ts.truthy()) {
        return Ok(None);
    }
    let age = compact_age(age_secs(ts, now)?);
    let (pre, post) = (num_of(pre)?, num_of(post)?);
    let pct = saved_percent(pre, post)?;
    Ok(Some(LastCompact {
        age,
        pre,
        post,
        pct,
    }))
}

pub fn last_compact(text: Option<&str>, now: f64) -> Py<Option<LastCompact>> {
    let Some(text) = text else { return Ok(None) };
    for line in lines(text).iter().rev() {
        let Some(found) = entry(line)? else { continue };
        if let Some(compact) = compact_of(&found, now)? {
            return Ok(Some(compact));
        }
    }
    Ok(None)
}

fn decision_age(found: &Value, now: f64) -> Py<String> {
    match found.get("ts") {
        Some(ts) if ts.truthy() => Ok(match age_secs(ts, now)? {
            age if age < 3600 => format!("{age}s ago"),
            age => format!("{}m ago", age.div_euclid(60)),
        }),
        _ => Ok("?".to_string()),
    }
}

fn decision_text(found: &Value) -> String {
    match found.get("decision") {
        Some(decision) => py_str(decision),
        None => found
            .get("compacted")
            .map(py_str)
            .unwrap_or_else(|| "unknown".into()),
    }
}

fn decision_line(found: &Value, now: f64) -> Py<String> {
    let tokens = found
        .get("tokens")
        .map(py_str)
        .unwrap_or_else(|| "?".into());
    let age = decision_age(found, now)?;
    Ok(format!(
        "  {age}: {} (tokens={tokens})",
        decision_text(found)
    ))
}

/// The newest idle-compact decisions, oldest first.
pub fn recent_decisions(text: &str, now: f64) -> Py<Vec<String>> {
    let all = lines(text);
    let mut found = Vec::new();
    let newest = all.iter().rev().filter_map(|l| idle_entry(l));
    for entry in newest.take(RECENT_DECISIONS) {
        found.push(decision_line(&entry?, now)?);
    }
    found.reverse();
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 10_000.0;

    #[test]
    fn stats_sort_each_decision_kind() {
        let text = concat!(
            "{\"hook\": \"idle-compact\", \"compacted\": true}\n",
            "{\"decision\": \"worker-lost\"}\n",
            "{\"decision\": \"worker-error-after-send\"}\n",
            "{\"decision\": \"idle\"}\n",
            "{\"hook\": \"other\"}\n",
        );
        let stats = idle_stats(Some(text)).unwrap();
        let counts = (
            stats.total,
            stats.compacted,
            stats.lost,
            stats.errors,
            stats.skipped,
        );
        assert_eq!(counts, (4, 1, 1, 1, 1));
    }

    #[test]
    fn last_compact_takes_the_newest_complete_entry() {
        let text = concat!(
            "{\"compacted\": true, \"tokens\": 100000, \"post_tokens\": 40000, \"ts\": 9000}\n",
            "{\"compacted\": true, \"tokens\": 5000}\n",
            "not json\n",
        );
        let compact = last_compact(Some(text), NOW).unwrap().unwrap();
        assert_eq!((compact.age.as_str(), compact.pct), ("16m ago", 60));
    }

    #[test]
    fn last_compact_stops_on_text_tokens() {
        let text = "{\"compacted\": 1, \"tokens\": \"a\", \"post_tokens\": \"b\", \"ts\": 1}\n";
        assert!(last_compact(Some(text), NOW).is_err());
    }

    #[test]
    fn recent_decisions_are_oldest_first_and_capped() {
        let mut text = String::new();
        for n in 0..7 {
            text.push_str(&format!(
                "{{\"decision\": \"d{n}\", \"ts\": {}}}\n",
                9990 + n
            ));
        }
        text.push_str("{\"hook\": \"idle-compact\"}\n");
        let found = recent_decisions(&text, NOW).unwrap();
        assert_eq!(found.len(), 5);
        assert_eq!(found[0], "  7s ago: d3 (tokens=?)");
        assert_eq!(found[4], "  ?: unknown (tokens=?)");
    }
}
