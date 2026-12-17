use crate::records::{
    by_project, field, in_names, is_str, previous_entry, tokens, Project, NOT_A_DECISION,
};
use ctx_guard_common::bigint::BigInt;
use ctx_guard_common::now_secs;
use ctx_guard_common::pyjson::Value;
use ctx_guard_common::pykeys::{stable_sort, Key};
use ctx_guard_common::pynum::{py_sum, Crash, Num};
use ctx_guard_common::pyobj::int_digits;

const MIN_SESSIONS_PER_PROJECT: usize = 5;
const MIN_REGRET_SAMPLES: usize = 3;
const DECAY_HALF_LIFE_DAYS: f64 = 30.0;
const MIN_THRESHOLD: i64 = 30_000;

/// One project's calibrated values, as `calibrate()` puts them in its dict.
pub struct Calibrated {
    pub key: Key,
    pub compact_threshold: BigInt,
    pub ceiling: BigInt,
    pub median_tokens: BigInt,
    pub median_regret: Value,
    pub session_count: usize,
    pub calibrated_at: f64,
}

type Weighted = (Num, f64);

/// Exponential decay weight; `time.time()` is read on every call, as Python does.
fn decay_weight(record: &Value) -> Result<f64, Crash> {
    let zero = Value::Int("0".to_string());
    let ts = Num::of(record.get("ts").unwrap_or(&zero)).ok_or(Crash)?;
    let age_days = Num::Float(now_secs()).sub(&ts)?.to_f64()? / 86400.0;
    if age_days < 0.0 {
        return Ok(1.0);
    }
    Ok(0.5f64.powf(age_days / DECAY_HALF_LIFE_DAYS))
}

fn is_regret(record: &Value) -> bool {
    is_str(field(record, "decision"), "regret")
}

fn labelled(record: &Value, wanted: bool) -> bool {
    matches!(record.get("compacted"), Some(Value::Bool(flag)) if *flag == wanted)
}

fn is_decision(record: &Value) -> Result<bool, Crash> {
    Ok(!in_names(field(record, "decision"), &NOT_A_DECISION)?)
}

fn sort_by_tokens(pool: &mut Vec<Weighted>) {
    stable_sort(pool, &|a: &Weighted, b: &Weighted| a.0.lt(&b.0));
}

fn total_weight(weights: impl Iterator<Item = f64>) -> Result<f64, Crash> {
    let items: Vec<Num> = weights.map(Num::Float).collect();
    py_sum(&items)?.to_f64()
}

/// The first item whose running weight reaches half the total, else the last one.
fn weighted_median<T: Clone>(sorted: &[(T, f64)]) -> Result<T, Crash> {
    let total = total_weight(sorted.iter().map(|(_, w)| *w))?;
    let mut cumulative = 0.0;
    for (item, weight) in sorted {
        cumulative += weight;
        if cumulative >= total / 2.0 {
            return Ok(item.clone());
        }
    }
    sorted.last().map(|(item, _)| item.clone()).ok_or(Crash)
}

/// A regret as a number and as the value it was read from, with its decay weight.
type WeightedRegret = ((Num, Value), f64);

fn regret_records(records: &[Value]) -> Result<Vec<WeightedRegret>, Crash> {
    let mut regrets = Vec::new();
    for record in records.iter().filter(|r| is_regret(r)) {
        let raw = field(record, "regret");
        if let Some(regret) = Num::of(raw) {
            regrets.push(((regret, raw.clone()), decay_weight(record)?));
        }
    }
    Ok(regrets)
}

fn median_regret(records: &[Value]) -> Result<Option<(Num, Value)>, Crash> {
    let mut regrets = regret_records(records)?;
    if regrets.len() < MIN_REGRET_SAMPLES {
        return Ok(None);
    }
    stable_sort(
        &mut regrets,
        &|a: &((Num, Value), f64), b: &((Num, Value), f64)| a.0 .0.lt(&b.0 .0),
    );
    weighted_median(&regrets).map(Some)
}

struct Pools {
    all: Vec<Weighted>,
    noncompact: Vec<Weighted>,
}

fn token_pools(records: &[Value]) -> Result<Pools, Crash> {
    let mut pools = Pools {
        all: Vec::new(),
        noncompact: Vec::new(),
    };
    for record in records.iter().filter(|r| !is_regret(r)) {
        let sample = (tokens(record), decay_weight(record)?);
        pools.all.push(sample.clone());
        if labelled(record, true) && is_decision(record)? {
            continue;
        }
        if labelled(record, false) && is_decision(record)? {
            pools.noncompact.push(sample);
        }
    }
    Ok(pools)
}

fn reached_own_threshold(record: &Value) -> Result<bool, Crash> {
    if !labelled(record, false) || !is_decision(record)? {
        return Ok(false);
    }
    match record.get("threshold") {
        None | Some(Value::Null) => Ok(false),
        Some(threshold) => Ok(tokens(record).ge(&Num::of(threshold).ok_or(Crash)?)),
    }
}

fn at_threshold_noncompact(records: &[Value]) -> Result<Vec<Weighted>, Crash> {
    let mut pool = Vec::new();
    for record in records {
        if reached_own_threshold(record)? {
            pool.push((tokens(record), decay_weight(record)?));
        }
    }
    Ok(pool)
}

fn int_of(number: f64) -> Result<BigInt, Crash> {
    BigInt::from_f64_trunc(number).ok_or(Crash)
}

fn times(value: &BigInt, factor: f64) -> Result<f64, Crash> {
    Ok(Num::Int(value.clone()).to_f64()? * factor)
}

/// `max(a, b)`: `a` unless `b` is greater.
fn max_int(a: BigInt, b: BigInt) -> BigInt {
    if b > a {
        b
    } else {
        a
    }
}

fn floor_threshold(value: BigInt) -> BigInt {
    max_int(BigInt::from_i64(MIN_THRESHOLD), value)
}

fn regret_bump(threshold: &BigInt, regret: &Num) -> Result<BigInt, Crash> {
    let excess = regret.sub(&Num::Float(0.6))?.to_f64()?;
    let share = if excess < 0.15 { excess } else { 0.15 };
    int_of(times(threshold, share)?)
}

fn with_regret(threshold: BigInt, regret: Option<&Num>) -> Result<BigInt, Crash> {
    match regret {
        Some(regret) if regret.gt(&Num::Float(0.6)) => {
            let bump = regret_bump(&threshold, regret)?;
            Ok(threshold.add(&bump))
        }
        _ => Ok(threshold),
    }
}

/// `None` for no sessions, where indexing would panic.
fn p90_tokens(all: &[Weighted]) -> Option<Num> {
    let mut sorted = all.to_vec();
    sort_by_tokens(&mut sorted);
    let index = (sorted.len() as f64 * 0.9) as usize;
    sorted
        .get(index)
        .or(sorted.last())
        .map(|found| found.0.clone())
}

fn ceiling_for(threshold: &BigInt, p90: &Num) -> Result<BigInt, Crash> {
    let doubled = threshold.add(threshold);
    let headroom = int_of(p90.to_f64()? * 1.2)?;
    let spread = int_of(times(threshold, 1.25)?)?;
    Ok(max_int(max_int(doubled, headroom), spread))
}

/// Leading digits and the count of the rest, for dividing integers too large for a float.
fn scaled(value: &BigInt) -> (f64, i32) {
    let digits = value.abs().to_string();
    let lead = &digits[..digits.len().min(17)];
    let mantissa: f64 = lead.parse().unwrap_or(0.0);
    (mantissa, (digits.len() - lead.len()) as i32)
}

/// `a / b` for two ints. Exact for ints a float holds; above that it is close but may differ
/// from CPython's correctly rounded result in the last bit.
fn int_ratio(a: &BigInt, b: &BigInt) -> Result<f64, Crash> {
    if let (Some(x), Some(y)) = (a.to_f64(), b.to_f64()) {
        return Ok(x / y);
    }
    let ((ma, ea), (mb, eb)) = (scaled(a), scaled(b));
    let ratio = ma / mb * 10f64.powi(ea - eb);
    if ratio.is_finite() {
        Ok(if a.is_negative() != b.is_negative() {
            -ratio
        } else {
            ratio
        })
    } else {
        Err(Crash)
    }
}

fn true_div(a: &Num, b: &Num) -> Result<f64, Crash> {
    match (a, b) {
        (Num::Int(x), Num::Int(y)) => int_ratio(x, y),
        _ => Ok(a.to_f64()? / b.to_f64()?),
    }
}

/// `prev.get("compact_threshold")` when `prev` is truthy: a truthy non-dict has no `.get`.
fn previous_threshold(previous: Option<&Value>) -> Result<Option<Num>, Crash> {
    let entry = match previous {
        Some(entry) if entry.truthy() => entry,
        _ => return Ok(None),
    };
    if !matches!(entry, Value::Dict(_)) {
        return Err(Crash);
    }
    match entry.get("compact_threshold") {
        Some(old) if old.truthy() => Num::of(old).map(Some).ok_or(Crash),
        _ => Ok(None),
    }
}

fn moved_far(threshold: &BigInt, old: &Num) -> Result<bool, Crash> {
    if !old.is_positive() {
        return Ok(false);
    }
    let change = Num::Int(threshold.clone()).sub(old)?.abs();
    Ok(true_div(&change, old)? > 0.25)
}

fn damped(threshold: &BigInt, old: &Num) -> Result<BigInt, Crash> {
    let half_move = Num::Int(threshold.clone()).sub(old)?.to_f64()? * 0.5;
    let target = old.add(&Num::Float(half_move))?.to_f64()?;
    Ok(floor_threshold(int_of(target)?))
}

/// Applies a large move halfway, to avoid oscillation, and keeps the ceiling above it.
fn damp(threshold: BigInt, ceiling: BigInt, old: Option<Num>) -> Result<(BigInt, BigInt), Crash> {
    let old = match old {
        Some(old) if moved_far(&threshold, &old)? => old,
        _ => return Ok((threshold, ceiling)),
    };
    let threshold = damped(&threshold, &old)?;
    let spread = int_of(times(&threshold, 1.25)?)?;
    Ok((threshold.clone(), max_int(ceiling, spread)))
}

fn calibrate_project(
    project: &Project,
    previous: &[(String, Value)],
) -> Result<Option<Calibrated>, Crash> {
    let records = &project.records;
    let regret = median_regret(records)?;
    let pools = token_pools(records)?;
    if pools.all.is_empty() {
        return Ok(None);
    }
    let at_threshold = at_threshold_noncompact(records)?;
    let mut pool = [at_threshold, pools.noncompact, pools.all.clone()]
        .into_iter()
        .find(|p| !p.is_empty())
        .unwrap_or_default();
    sort_by_tokens(&mut pool);
    let median_tokens = weighted_median(&pool)?;
    let base = floor_threshold(int_of(median_tokens.to_f64()? * 0.85)?);
    let threshold = with_regret(base, regret.as_ref().map(|(n, _)| n))?;
    let Some(p90) = p90_tokens(&pools.all) else {
        return Ok(None);
    };
    let ceiling = ceiling_for(&threshold, &p90)?;
    let old = previous_threshold(previous_entry(previous, &project.key))?;
    let (threshold, ceiling) = damp(threshold, ceiling, old)?;
    Ok(Some(Calibrated {
        key: project.key.clone(),
        compact_threshold: threshold,
        ceiling,
        median_tokens: median_tokens.truncate()?,
        median_regret: regret.map_or(Value::Null, |(_, raw)| canonical(raw)),
        session_count: records.len(),
        calibrated_at: now_secs(),
    }))
}

fn canonical(value: Value) -> Value {
    match value {
        Value::Int(digits) => Value::Int(int_digits(&digits)),
        other => other,
    }
}

/// Per-project thresholds from the outcomes, damped against the previous calibration.
pub fn calibrate(
    outcomes: &[Value],
    previous: &[(String, Value)],
) -> Result<Vec<Calibrated>, Crash> {
    let mut calibrated = Vec::new();
    for project in by_project(outcomes)? {
        if project.records.len() < MIN_SESSIONS_PER_PROJECT {
            continue;
        }
        calibrated.extend(calibrate_project(&project, previous)?);
    }
    Ok(calibrated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ctx_guard_common::pytext::loads;

    fn records(lines: &[&str]) -> Vec<Value> {
        lines.iter().map(|l| loads(l).unwrap().unwrap()).collect()
    }

    fn now() -> i64 {
        now_secs() as i64
    }

    #[test]
    fn p90_of_no_sessions_is_none_instead_of_a_panic() {
        assert!(p90_tokens(&[]).is_none());
    }

    #[test]
    fn p90_of_one_session_is_that_session() {
        let one = [(Num::Float(5.0), 1.0)];
        assert!(matches!(p90_tokens(&one), Some(Num::Float(x)) if x == 5.0));
    }

    #[test]
    fn weighted_median_takes_the_first_item_past_half() {
        let items = vec![(1, 1.0), (2, 1.0), (3, 1.0), (4, 1.0)];
        assert_eq!(weighted_median(&items), Ok(2));
        assert_eq!(weighted_median(&[(9, 0.0)]), Ok(9));
    }

    #[test]
    fn five_fresh_sessions_give_a_threshold_below_their_median() {
        let ts = now();
        let line = format!(r#"{{"tokens": 100000, "ts": {ts}, "compacted": false}}"#);
        let outcomes = records(&[&line, &line, &line, &line, &line]);
        let result = calibrate(&outcomes, &[]).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].compact_threshold.to_string(), "85000");
        assert_eq!(result[0].ceiling.to_string(), "170000");
        assert_eq!(result[0].median_tokens.to_string(), "100000");
    }

    #[test]
    fn a_large_move_is_damped_halfway() {
        let threshold = BigInt::from_i64(200_000);
        let old = Some(Num::small(100_000));
        let (damped, ceiling) = damp(threshold, BigInt::from_i64(0), old).unwrap();
        assert_eq!(damped.to_string(), "150000");
        assert_eq!(ceiling.to_string(), "187500");
    }

    #[test]
    fn a_truthy_non_dict_previous_entry_raises() {
        let list = Value::List(vec![Value::Null]);
        assert!(previous_threshold(Some(&list)).is_err());
        assert!(previous_threshold(Some(&Value::List(vec![])))
            .unwrap()
            .is_none());
        let text = Value::Dict(vec![("compact_threshold".into(), Value::Str("x".into()))]);
        assert!(previous_threshold(Some(&text)).is_err());
    }

    #[test]
    fn huge_int_ratio_stays_close() {
        let a = BigInt::parse(&format!("3{}", "0".repeat(400))).unwrap();
        let b = BigInt::parse(&format!("1{}", "0".repeat(400))).unwrap();
        assert!((int_ratio(&a, &b).unwrap() - 3.0).abs() < 1e-12);
    }

    #[test]
    fn a_text_threshold_raises_on_compare() {
        let outcomes = records(&[r#"{"tokens": 1, "compacted": false, "threshold": "x"}"#]);
        assert!(at_threshold_noncompact(&outcomes).is_err());
    }
}
