use crate::deferred::{deferred_summary, newest_with_deferred, DeferredSummary};
use crate::key::{Counter, Key, KeySet};
use crate::num::{round_half_even, Num};
use crate::paths::transcript_paths;
use crate::pysort;
use crate::scan::{scan_transcript, Compact, Scan};
use crate::Crash;
use ctx_guard_common::bigint::BigInt;
use std::ffi::OsStr;

const CHARS_PER_TOKEN: u64 = 4;
const TOP_ITEMS: usize = 10;

pub struct Spread {
    pub count: usize,
    pub min: Num,
    pub median: BigInt,
    pub max: Num,
}

pub struct Report {
    pub days: BigInt,
    pub sessions: usize,
    pub session_start: Option<Spread>,
    pub after_compact: Option<Spread>,
    pub after_compact_by_trigger: Vec<(Key, Option<Spread>)>,
    pub reattached_per_compact: Vec<(Key, BigInt)>,
    pub reattached_skills_total: Vec<(Key, BigInt)>,
    pub deferred_tools: DeferredSummary,
}

/// `min()`: the first of the smallest values.
fn smallest(values: &[Num]) -> Num {
    let mut best = &values[0];
    for value in &values[1..] {
        if value.lt(best) {
            best = value;
        }
    }
    best.clone()
}

/// `max()`: the first of the largest values.
fn largest(values: &[Num]) -> Num {
    let mut best = &values[0];
    for value in &values[1..] {
        if value.gt(best) {
            best = value;
        }
    }
    best.clone()
}

/// `int(statistics.median(values))`, sorting as CPython does.
fn median(values: &[Num]) -> Result<BigInt, Crash> {
    let mut data = values.to_vec();
    pysort::sort(&mut data, &|a: &Num, b: &Num| a.lt(b));
    let n = data.len();
    if n % 2 == 1 {
        return data[n / 2].truncate();
    }
    let middle = data[n / 2 - 1].add(&data[n / 2])?;
    crate::num::truncate_float(middle.half()?)
}

fn spread(values: &[Num]) -> Result<Option<Spread>, Crash> {
    if values.is_empty() {
        return Ok(None);
    }
    Ok(Some(Spread {
        count: values.len(),
        min: smallest(values),
        median: median(values)?,
        max: largest(values),
    }))
}

/// `round(chars / count)` with true division, as Python rounds it.
fn rounded_share(chars: u64, count: u64) -> Result<BigInt, Crash> {
    let share = BigInt::from_u128(u128::from(chars))
        .div_to_f64(count)
        .ok_or(Crash("integer division result too large for a float"))?;
    round_half_even(share)
}

/// Average estimated tokens per attachment type per compact, biggest first.
fn average_parts(compacts: &[Compact]) -> Result<Vec<(Key, BigInt)>, Crash> {
    let mut total = Counter::default();
    for compact in compacts {
        total.update(&compact.parts);
    }
    let count = compacts.len().max(1) as u64;
    total
        .most_common()
        .into_iter()
        .map(|(kind, chars)| {
            let per_compact = BigInt::from_u128(u128::from(chars))
                .div_to_f64(count)
                .ok_or(Crash("integer division result too large for a float"))?;
            Ok((kind, round_half_even(per_compact / CHARS_PER_TOKEN as f64)?))
        })
        .collect()
}

fn skill_totals(compacts: &[Compact]) -> Result<Vec<(Key, BigInt)>, Crash> {
    let mut total = Counter::default();
    for compact in compacts {
        total.update(&compact.skills);
    }
    let mut top = total.most_common();
    top.truncate(TOP_ITEMS);
    top.into_iter()
        .map(|(name, chars)| Ok((name, rounded_share(chars, CHARS_PER_TOKEN)?)))
        .collect()
}

/// `sorted({compact["trigger"] for compact in compacts})`.
fn sorted_triggers(compacts: &[Compact]) -> Result<Vec<Key>, Crash> {
    let mut set = KeySet::default();
    for compact in compacts {
        set.insert(Key::of(&compact.trigger)?);
    }
    let mut triggers: Vec<Key> = set.iter().cloned().collect();
    let texts = triggers.iter().filter(|key| key.is_str()).count();
    if triggers.len() > 1 && texts != 0 && texts != triggers.len() {
        return Err(Crash(
            "'<' not supported between instances of 'str' and a number",
        ));
    }
    pysort::sort(&mut triggers, &|a: &Key, b: &Key| {
        a.less(b).unwrap_or(false)
    });
    Ok(triggers)
}

fn tokens_of(compact: &Compact) -> Option<Num> {
    compact.tokens.clone()
}

fn after_compact_by_trigger(compacts: &[Compact]) -> Result<Vec<(Key, Option<Spread>)>, Crash> {
    sorted_triggers(compacts)?
        .into_iter()
        .map(|trigger| {
            let mut values = Vec::new();
            for compact in compacts {
                if Key::of(&compact.trigger)?.equals(&trigger) {
                    values.extend(tokens_of(compact));
                }
            }
            Ok((trigger, spread(&values)?))
        })
        .collect()
}

fn scan_all(paths: &[std::path::PathBuf]) -> Result<Vec<Scan>, Crash> {
    paths.iter().map(|path| scan_transcript(path)).collect()
}

pub fn generate_report(projects: &OsStr, days: BigInt) -> Result<Report, Crash> {
    let paths = transcript_paths(projects, &days)?;
    let scans = scan_all(&paths)?;
    let first_calls: Vec<Num> = scans
        .iter()
        .filter_map(|scan| scan.first_call.clone())
        .collect();
    let compacts: Vec<Compact> = scans.into_iter().flat_map(|scan| scan.compacts).collect();
    let after: Vec<Num> = compacts.iter().filter_map(tokens_of).collect();
    Ok(Report {
        sessions: paths.len(),
        session_start: spread(&first_calls)?,
        after_compact: spread(&after)?,
        after_compact_by_trigger: after_compact_by_trigger(&compacts)?,
        reattached_per_compact: average_parts(&compacts)?,
        reattached_skills_total: skill_totals(&compacts)?,
        deferred_tools: deferred_summary(&newest_with_deferred(&paths)?)?,
        days,
    })
}

#[cfg(test)]
mod tests {
    use super::{median, rounded_share};
    use crate::num::Num;

    fn median_text(values: &[Num]) -> String {
        median(values)
            .map(|n| n.to_string())
            .unwrap_or_else(|_| "crash".into())
    }

    #[test]
    fn median_of_an_even_count_halves_the_middle_pair() {
        assert_eq!(median_text(&[Num::small(1), Num::small(4)]), "2");
        assert_eq!(
            median_text(&[Num::small(3), Num::small(1), Num::small(2)]),
            "2"
        );
        assert_eq!(median_text(&[Num::Float(1.5), Num::small(7)]), "4");
    }

    #[test]
    fn median_of_nan_crashes_when_it_is_picked() {
        assert_eq!(median_text(&[Num::Float(f64::NAN)]), "crash");
        assert_eq!(
            median_text(&[Num::Float(f64::INFINITY), Num::small(1)]),
            "crash"
        );
    }

    #[test]
    fn shares_round_half_to_even() {
        assert_eq!(rounded_share(10, 4).unwrap().to_string(), "2");
        assert_eq!(rounded_share(14, 4).unwrap().to_string(), "4");
        assert_eq!(rounded_share(6, 4).unwrap().to_string(), "2");
    }
}
