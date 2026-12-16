use crate::py::{count, dict, field, is_str, number, sum_numbers};
use ctx_guard_common::pyjson::Value;
use ctx_guard_common::pynum::{py_sum, Crash, Num};
use ctx_guard_common::pytext::load_object;
use std::path::Path;

/// Where the budget summary reads its two JSON files.
pub struct BudgetFiles<'a> {
    pub trim_check: &'a Path,
    pub compact_points: &'a Path,
}

pub struct Budgets {
    pub bash_trims: usize,
    pub bash_bytes_spilled: Num,
    pub mcp_trims: usize,
    pub mcp_bytes_cut: Num,
    pub trim_verdicts: Vec<(String, Value)>,
    pub compact_points: Vec<(String, Vec<Value>)>,
    pub cache_wait_candidates: usize,
}

fn with_event<'a>(entries: &'a [Value], event: &str) -> Vec<&'a Value> {
    entries
        .iter()
        .filter(|e| is_str(field(e, "event"), event))
        .collect()
}

/// `e.get(key, 0)`: a missing key is `0`, a key holding `null` stays `None`.
fn bytes_field(entry: &Value, key: &str) -> Value {
    entry
        .get(key)
        .cloned()
        .unwrap_or(Value::Int("0".to_string()))
}

fn bytes_spilled(bash: &[&Value]) -> Result<Num, Crash> {
    let values: Vec<Value> = bash.iter().map(|e| bytes_field(e, "bytes")).collect();
    sum_numbers(&values)
}

/// `max(0, bytes - bytes_shown)`: the difference when it is above zero, else the int `0`.
fn bytes_cut(entry: &Value) -> Result<Num, Crash> {
    let bytes = number(&bytes_field(entry, "bytes"))?;
    let shown = number(&bytes_field(entry, "bytes_shown"))?;
    let difference = bytes.sub(&shown)?;
    Ok(if difference.is_positive() {
        difference
    } else {
        Num::small(0)
    })
}

fn mcp_bytes_cut(mcp: &[&Value]) -> Result<Num, Crash> {
    let cuts = mcp
        .iter()
        .map(|e| bytes_cut(e))
        .collect::<Result<Vec<_>, _>>()?;
    py_sum(&cuts)
}

/// `.get("verdicts", {}).items()`: anything but a dict there raises.
fn verdict_pairs(check: &[(String, Value)]) -> Result<Vec<(String, Value)>, Crash> {
    match check.iter().find(|(k, _)| k == "verdicts") {
        None => Ok(Vec::new()),
        Some((_, Value::Dict(pairs))) => Ok(pairs.clone()),
        Some(_) => Err(Crash),
    }
}

/// Claude Code version -> the `honored` value of each dict verdict.
fn trim_verdicts(path: &Path) -> Result<Vec<(String, Value)>, Crash> {
    let pairs = verdict_pairs(&load_object(path)?)?;
    Ok(pairs
        .into_iter()
        .filter(|(_, entry)| matches!(entry, Value::Dict(_)))
        .map(|(version, entry)| (version, field(&entry, "honored").clone()))
        .collect())
}

fn sample_tokens(samples: &[Value]) -> Vec<Value> {
    samples
        .iter()
        .filter(|s| matches!(s, Value::Dict(_)))
        .map(|s| field(s, "tokens").clone())
        .collect()
}

/// Window setting -> the tokens of each recorded compact point, for list values only.
fn compact_points(path: &Path) -> Result<Vec<(String, Vec<Value>)>, Crash> {
    Ok(load_object(path)?
        .into_iter()
        .filter_map(|(window, samples)| match samples {
            Value::List(items) => Some((window, sample_tokens(&items))),
            _ => None,
        })
        .collect())
}

pub fn budget_summary(entries: &[Value], files: &BudgetFiles) -> Result<Budgets, Crash> {
    let bash = with_event(entries, "bash_spill");
    let mcp = with_event(entries, "mcp_trim");
    Ok(Budgets {
        bash_trims: bash.len(),
        bash_bytes_spilled: bytes_spilled(&bash)?,
        mcp_trims: mcp.len(),
        mcp_bytes_cut: mcp_bytes_cut(&mcp)?,
        trim_verdicts: trim_verdicts(files.trim_check)?,
        compact_points: compact_points(files.compact_points)?,
        cache_wait_candidates: entries
            .iter()
            .filter(|e| is_str(field(e, "result"), "cache-wait-candidate"))
            .count(),
    })
}

impl Budgets {
    pub fn value(&self) -> Value {
        let points = self
            .compact_points
            .iter()
            .map(|(window, tokens)| (window.clone(), Value::List(tokens.clone())))
            .collect();
        dict(vec![
            ("bash_trims", count(self.bash_trims)),
            ("bash_bytes_spilled", self.bash_bytes_spilled.to_value()),
            ("mcp_trims", count(self.mcp_trims)),
            ("mcp_bytes_cut", self.mcp_bytes_cut.to_value()),
            ("trim_verdicts", Value::Dict(self.trim_verdicts.clone())),
            ("compact_points", Value::Dict(points)),
            ("cache_wait_candidates", count(self.cache_wait_candidates)),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ctx_guard_common::pytext::loads;

    fn value(text: &str) -> Value {
        loads(text).unwrap().unwrap()
    }

    #[test]
    fn a_cut_below_zero_counts_as_the_int_zero() {
        assert_eq!(
            bytes_cut(&value(r#"{"bytes": 5, "bytes_shown": 9}"#))
                .unwrap()
                .text(),
            "0"
        );
        assert_eq!(bytes_cut(&value(r#"{"bytes": 0.0}"#)).unwrap().text(), "0");
        assert_eq!(
            bytes_cut(&value(r#"{"bytes": 7.5, "bytes_shown": 2}"#))
                .unwrap()
                .text(),
            "5.5"
        );
        assert!(bytes_cut(&value(r#"{"bytes": null}"#)).is_err());
    }

    #[test]
    fn verdicts_must_be_a_dict_when_present() {
        let check = |text: &str| match value(text) {
            Value::Dict(pairs) => verdict_pairs(&pairs),
            _ => unreachable!(),
        };
        assert!(check(r#"{"verdicts": []}"#).is_err());
        assert!(check("{}").unwrap().is_empty());
        assert_eq!(check(r#"{"verdicts": {"1": 2}}"#).unwrap().len(), 1);
    }
}
