use crate::bigint::BigInt;
use crate::jsonl::{parse_line, TRANSCRIPT_LINE_DEPTH};
use crate::keys::{stable_sort, Key, Norm, OrderedMap};
use crate::localtime::{activity_keys, ord_to_ymd};
use crate::num::{py_max, py_sum, Num};
use crate::recall::Recall;
use crate::sessions::{session_state, SessionState};
use crate::values::{
    computed, count, dict, field, field_or, int, is_str, numeric, numeric_opt, short_id, text,
    Numeric,
};
use crate::Crash;
use ctx_guard_common::pyjson::Value;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const LIVE_SESSION_MAX_AGE_SECONDS: i64 = 14400;
const CLOSED_SESSION_SHOW_SECONDS: i64 = 600;
const IDLE_SESSION_THRESHOLD_SECONDS: i64 = 1800;
const IMPLICIT_COMPACT_MIN_DROP: i64 = 10000;
const IMPLICIT_COMPACT_MAX_GAP: i64 = 600;
const EXPLICIT_COMPACT_MARGIN: i64 = 60;
const SKIP_RESULTS: [&str; 5] = [
    "activity-during-wait",
    "screen-not-safe",
    "no-transcript",
    "needs-compact",
    "queued",
];
const ERROR_RESULTS: [&str; 3] = ["error", "worker-error", "worker-error-after-send"];

/// One compaction marker on the chart, with the fields it is written with.
#[derive(Clone)]
pub struct Marker {
    pub ts: Num,
    pub by_ctx_guard: bool,
    pub sid: String,
    pub pairs: Vec<(String, Value)>,
}

impl Marker {
    pub fn to_value(&self) -> Value {
        Value::Dict(self.pairs.clone())
    }
}

/// A session with readings: its short id, full id and first reading.
pub struct Session {
    pub sid: String,
    pub id: String,
    pub since: Num,
}

/// A compaction found in the hook logs: its session (`None` when it had none) and what it saved.
#[derive(Clone)]
pub struct Logged {
    pub sid: Option<String>,
    pub saved: Option<BigInt>,
}

/// `compute_dashboard_data`, with the markers and sessions kept apart for the live pass.
pub struct Computed {
    pub stats: Vec<(String, Value)>,
    pub timeline: Vec<(String, Value)>,
    pub markers: Vec<Marker>,
    pub live: Vec<(String, String, Num)>,
    pub sessions: Vec<Session>,
    pub logged: Vec<Logged>,
}

pub fn now_secs() -> f64 {
    ctx_guard_common::now_secs()
}

fn small(value: i64) -> Num {
    Num::small(value)
}

fn positive(value: Option<Numeric>) -> Option<Numeric> {
    value.filter(|n| n.num.is_positive())
}

fn is_real_compaction(outcome: &Value) -> Result<bool, Crash> {
    let compacted = field(outcome, "compacted")?.is_some_and(Value::truthy);
    let regret = field(outcome, "decision")?.is_some_and(|d| is_str(d, "regret"));
    Ok(compacted && !regret)
}

/// `_saved`: what a compaction saved, when both counts are plain numbers and it shrank.
pub fn saved_tokens(before: &Value, after: &Value) -> Result<Option<BigInt>, Crash> {
    let plain = |v: &Value| match v {
        Value::Bool(_) => None,
        other => numeric(other),
    };
    let (Some(before), Some(after)) = (plain(before), plain(after)) else {
        return Ok(None);
    };
    if before.num.gt(&after.num) && after.num.is_positive() {
        return Ok(Some(before.num.sub(&after.num)?.truncate()?));
    }
    Ok(None)
}

#[derive(Clone)]
struct Point {
    ts: Numeric,
    tokens: Numeric,
}

struct Mark {
    sid: String,
    ts: Numeric,
    before: Numeric,
    post: Value,
}

struct Implicit {
    ts: Numeric,
    start_ts: Numeric,
    sid: String,
    before: BigInt,
    after: BigInt,
    saved: BigInt,
    gap_seconds: BigInt,
}

impl Implicit {
    fn to_value(&self) -> Value {
        dict(vec![
            ("ts", self.ts.raw.clone()),
            ("start_ts", self.start_ts.raw.clone()),
            ("session_id", text(&self.sid)),
            ("before", int(&self.before)),
            ("after", int(&self.after)),
            ("saved", int(&self.saved)),
            ("gap_seconds", int(&self.gap_seconds)),
        ])
    }
}

struct Outcomes {
    token_timeline: Vec<(Num, Value)>,
    trajectories: OrderedMap<String, Vec<Point>>,
    cwds: OrderedMap<String, (Numeric, Value)>,
    thresholds: OrderedMap<String, (Value, Value)>,
    compact_events: Vec<(Value, Value)>,
    compacted_count: usize,
    total_savings: BigInt,
    savings: Vec<BigInt>,
    token_values: Vec<Numeric>,
    threshold: Value,
    ceiling: Value,
    points: OrderedMap<String, Vec<(Numeric, BigInt)>>,
    priced_ts: OrderedMap<String, Vec<Num>>,
    unpriced_ts: OrderedMap<String, Vec<(Num, usize)>>,
    marks: Vec<Mark>,
    full_ids: OrderedMap<String, String>,
    logged: Vec<Logged>,
    last_seen: OrderedMap<String, Numeric>,
    last_compaction: OrderedMap<String, (Numeric, BigInt)>,
}

struct Reading<'a> {
    outcome: &'a Value,
    ts: &'a Numeric,
    tokens: &'a Numeric,
    session_id: &'a Value,
    cwd: &'a Value,
    compacted: bool,
    post: &'a Value,
}

impl Outcomes {
    fn new() -> Outcomes {
        Outcomes {
            token_timeline: Vec::new(),
            trajectories: OrderedMap::default(),
            cwds: OrderedMap::default(),
            thresholds: OrderedMap::default(),
            compact_events: Vec::new(),
            compacted_count: 0,
            total_savings: BigInt::zero(),
            savings: Vec::new(),
            token_values: Vec::new(),
            threshold: Value::Null,
            ceiling: Value::Null,
            points: OrderedMap::default(),
            priced_ts: OrderedMap::default(),
            unpriced_ts: OrderedMap::default(),
            marks: Vec::new(),
            full_ids: OrderedMap::default(),
            logged: Vec::new(),
            last_seen: OrderedMap::default(),
            last_compaction: OrderedMap::default(),
        }
    }

    fn visit(&mut self, outcome: &Value) -> Result<(), Crash> {
        let ts_raw = field_or(outcome, "ts", Value::Null)?;
        let ts = numeric(&ts_raw);
        let tokens_raw = field_or(outcome, "tokens", Value::Int("0".into()))?;
        let session_id = field_or(outcome, "session_id", text(""))?;
        let cwd = field_or(outcome, "cwd", text(""))?;
        let compacted = is_real_compaction(outcome)?;
        let post = field_or(outcome, "post_tokens", Value::Null)?;
        self.note_last_seen(&session_id, ts.as_ref())?;
        let tokens = positive(numeric(&tokens_raw));
        if let (Some(ts), Some(tokens)) = (&ts, &tokens) {
            self.add_reading(Reading {
                outcome,
                ts,
                tokens,
                session_id: &session_id,
                cwd: &cwd,
                compacted,
                post: &post,
            })?;
        }
        if let Some(tokens) = tokens {
            self.token_values.push(tokens);
        }
        if compacted {
            self.add_compaction(&ts_raw, &tokens_raw, &post, &session_id)?;
        }
        self.note_global_thresholds(outcome)
    }

    fn note_last_seen(&mut self, session_id: &Value, ts: Option<&Numeric>) -> Result<(), Crash> {
        let Some(ts) = ts else { return Ok(()) };
        if !session_id.truthy() {
            return Ok(());
        }
        let sid = short_id(session_id)?;
        let keep = match self.last_seen.get(&sid) {
            Some(seen) if seen.num.gt(&ts.num) => seen.clone(),
            _ => ts.clone(),
        };
        self.last_seen.insert(sid, keep);
        Ok(())
    }

    fn add_reading(&mut self, r: Reading) -> Result<(), Crash> {
        let point = dict(vec![
            ("ts", r.ts.raw.clone()),
            ("tokens", r.tokens.raw.clone()),
            ("compacted", Value::Bool(r.compacted)),
            ("post_tokens", r.post.clone()),
        ]);
        self.token_timeline.push((r.ts.num.clone(), point));
        if !r.session_id.truthy() {
            return Ok(());
        }
        let sid = short_id(r.session_id)?;
        self.trajectories
            .or_insert_with(sid.clone(), Vec::new)
            .push(Point {
                ts: r.ts.clone(),
                tokens: r.tokens.clone(),
            });
        if let Value::Str(full) = r.session_id {
            self.full_ids.insert(sid.clone(), full.clone());
        }
        if r.compacted {
            self.marks.push(Mark {
                sid: sid.clone(),
                ts: r.ts.clone(),
                before: r.tokens.clone(),
                post: r.post.clone(),
            });
            self.note_compaction(&sid, r.ts, r.post)?;
        }
        self.note_cwd(&sid, r.ts, r.cwd);
        self.note_session_thresholds(&sid, r.outcome)?;
        let whole = r.tokens.num.truncate()?;
        self.points
            .or_insert_with(sid, Vec::new)
            .push((r.ts.clone(), whole));
        Ok(())
    }

    fn note_compaction(&mut self, sid: &str, ts: &Numeric, post: &Value) -> Result<(), Crash> {
        let Some(post) = positive(numeric(post)) else {
            return Ok(());
        };
        let newer = match self.last_compaction.get(&sid.to_string()) {
            None => true,
            Some((known, _)) => ts.num.ge(&known.num),
        };
        if newer {
            let whole = post.num.truncate()?;
            self.last_compaction
                .insert(sid.to_string(), (ts.clone(), whole));
        }
        Ok(())
    }

    fn note_cwd(&mut self, sid: &str, ts: &Numeric, cwd: &Value) {
        if !cwd.truthy() {
            return;
        }
        let key = sid.to_string();
        let newer = match self.cwds.get(&key) {
            None => true,
            Some((known, _)) => ts.num.gt(&known.num),
        };
        if newer {
            self.cwds.insert(key, (ts.clone(), cwd.clone()));
        }
    }

    fn note_session_thresholds(&mut self, sid: &str, outcome: &Value) -> Result<(), Crash> {
        let t = positive(numeric_opt(field(outcome, "threshold")?));
        let c = positive(numeric_opt(field(outcome, "ceiling")?));
        let slot = self
            .thresholds
            .or_insert_with(sid.to_string(), || (Value::Null, Value::Null));
        if let Some(t) = t {
            slot.0 = t.raw;
        }
        if let Some(c) = c {
            slot.1 = c.raw;
        }
        Ok(())
    }

    fn add_compaction(
        &mut self,
        ts_raw: &Value,
        tokens_raw: &Value,
        post: &Value,
        session_id: &Value,
    ) -> Result<(), Crash> {
        self.compacted_count += 1;
        let sid = if session_id.truthy() {
            Some(short_id(session_id)?)
        } else {
            None
        };
        let logged_index = self.logged.len();
        self.logged.push(Logged {
            sid: sid.clone(),
            saved: saved_tokens(tokens_raw, post)?,
        });
        let known = known_savings(tokens_raw, post);
        self.note_explicit_ts(sid, ts_raw, known.is_none().then_some(logged_index));
        let Some((tokens, post_n)) = known else {
            return Ok(());
        };
        let diff = tokens.num.sub(&post_n.num)?;
        let saved = diff.truncate()?;
        self.total_savings = self.total_savings.add(&saved);
        self.savings.push(saved);
        let event = dict(vec![
            ("ts", ts_raw.clone()),
            ("pre", tokens_raw.clone()),
            ("post", post.clone()),
            ("saved", diff.to_value()),
        ]);
        self.compact_events.push((ts_raw.clone(), event));
        Ok(())
    }

    fn note_explicit_ts(&mut self, sid: Option<String>, ts_raw: &Value, unpriced: Option<usize>) {
        let (Some(sid), Some(ts)) = (sid, numeric(ts_raw)) else {
            return;
        };
        let rounded = ts.num.round_tenths();
        match unpriced {
            Some(index) => self
                .unpriced_ts
                .or_insert_with(sid, Vec::new)
                .push((rounded, index)),
            None => self.priced_ts.or_insert_with(sid, Vec::new).push(rounded),
        }
    }

    fn note_global_thresholds(&mut self, outcome: &Value) -> Result<(), Crash> {
        if let Some(t) = positive(numeric_opt(field(outcome, "threshold")?)) {
            self.threshold = t.raw;
        }
        if let Some(c) = positive(numeric_opt(field(outcome, "ceiling")?)) {
            self.ceiling = c.raw;
        }
        Ok(())
    }
}

fn known_savings(tokens_raw: &Value, post: &Value) -> Option<(Numeric, Numeric)> {
    match (numeric(tokens_raw), numeric(post)) {
        (Some(tokens), Some(post_n)) if tokens.num.gt(&post_n.num) && post_n.num.is_positive() => {
            Some((tokens, post_n))
        }
        _ => None,
    }
}

fn same_ts(a: &Numeric, b: &Numeric) -> bool {
    let both_nan =
        matches!((&a.num, &b.num), (Num::Float(x), Num::Float(y)) if x.is_nan() && y.is_nan());
    both_nan || a.num.same_value(&b.num)
}

fn point_tuple_lt(a: &(Numeric, BigInt), b: &(Numeric, BigInt)) -> bool {
    if same_ts(&a.0, &b.0) {
        return a.1 < b.1;
    }
    a.0.num.lt(&b.0.num)
}

fn sort_points_by_ts(points: &mut Vec<(Numeric, BigInt)>) {
    let keys: Vec<Option<Num>> = points.iter().map(|p| Some(p.0.num.clone())).collect();
    if !is_sorted(&keys) {
        stable_sort(points, &point_tuple_lt);
    }
}

fn implicit_compactions(
    points: &mut OrderedMap<String, Vec<(Numeric, BigInt)>>,
) -> Result<Vec<Implicit>, Crash> {
    let mut found = Vec::new();
    for (sid, pts) in points.iter_mut() {
        sort_points_by_ts(pts);
        for pair in pts.windows(2) {
            let (prev, curr) = (&pair[0], &pair[1]);
            let drop = prev.1.sub(&curr.1);
            let gap = curr.0.num.sub(&prev.0.num)?;
            if drop >= BigInt::from_i64(IMPLICIT_COMPACT_MIN_DROP)
                && gap.le(&small(IMPLICIT_COMPACT_MAX_GAP))
            {
                found.push(Implicit {
                    ts: curr.0.clone(),
                    start_ts: prev.0.clone(),
                    sid: sid.clone(),
                    before: prev.1.clone(),
                    after: curr.1.clone(),
                    saved: drop,
                    gap_seconds: gap.round()?,
                });
            }
        }
    }
    Ok(found)
}

/// An implicit drop is the same compaction as a logged one when that one falls inside the two
/// readings it was found between, give or take the margin.
fn overlaps_explicit(ic: &Implicit, times: Option<&Vec<Num>>) -> Result<bool, Crash> {
    let (low, high) = explicit_window(ic)?;
    Ok(times
        .into_iter()
        .flatten()
        .any(|et| low.le(et) && et.le(&high)))
}

fn explicit_window(ic: &Implicit) -> Result<(Num, Num), Crash> {
    let low = ic.start_ts.num.sub(&small(EXPLICIT_COMPACT_MARGIN))?;
    let high = ic.ts.num.add(&small(EXPLICIT_COMPACT_MARGIN))?;
    Ok((low, high))
}

/// `_spanned_unpriced_entry`: the first logged compaction without savings inside the window.
fn spanned_unpriced(
    ic: &Implicit,
    times: Option<&Vec<(Num, usize)>>,
) -> Result<Option<usize>, Crash> {
    let (low, high) = explicit_window(ic)?;
    Ok(times
        .into_iter()
        .flatten()
        .find(|(et, _)| low.le(et) && et.le(&high))
        .map(|(_, index)| *index))
}

struct Deduped {
    kept: Vec<Implicit>,
    absorbed: Vec<(usize, BigInt)>,
}

fn dedupe(
    implicit: Vec<Implicit>,
    priced: &OrderedMap<String, Vec<Num>>,
    unpriced: &OrderedMap<String, Vec<(Num, usize)>>,
) -> Result<Deduped, Crash> {
    let mut deduped = Deduped {
        kept: Vec::new(),
        absorbed: Vec::new(),
    };
    for ic in implicit {
        if overlaps_explicit(&ic, priced.get(&ic.sid))? {
            continue;
        }
        match spanned_unpriced(&ic, unpriced.get(&ic.sid))? {
            Some(index) => {
                if !deduped.absorbed.iter().any(|(taken, _)| *taken == index) {
                    deduped.absorbed.push((index, ic.saved));
                }
            }
            None => deduped.kept.push(ic),
        }
    }
    Ok(deduped)
}

struct HookStat {
    text: String,
    total: u64,
    results: OrderedMap<Norm, (String, u64)>,
    errors: u64,
    last_ts: Option<Numeric>,
    last_error: Option<(Value, Value)>,
}

impl HookStat {
    fn to_value(&self) -> Value {
        let mut pairs = vec![
            ("total".to_string(), count(self.total as usize)),
            ("results".to_string(), counts(&self.results)),
            ("errors".to_string(), count(self.errors as usize)),
            (
                "last_ts".to_string(),
                self.last_ts
                    .as_ref()
                    .map_or(Value::Null, |ts| ts.raw.clone()),
            ),
        ];
        if let Some((message, ts)) = &self.last_error {
            pairs.push(("last_error".to_string(), message.clone()));
            pairs.push(("last_error_ts".to_string(), ts.clone()));
        }
        Value::Dict(pairs)
    }
}

fn counts(map: &OrderedMap<Norm, (String, u64)>) -> Value {
    Value::Dict(
        map.iter()
            .map(|(_, (key, n))| (key.clone(), count(*n as usize)))
            .collect(),
    )
}

fn bump(map: &mut OrderedMap<Norm, (String, u64)>, key: &Key) {
    map.or_insert_with(key.norm.clone(), || (key.text.clone(), 0))
        .1 += 1;
}

struct Logs {
    hooks: OrderedMap<Norm, HookStat>,
    cache_ratio: Vec<(Num, Value)>,
    hourly: OrderedMap<String, OrderedMap<Norm, (String, u64)>>,
    minute: OrderedMap<String, OrderedMap<Norm, (String, u64)>>,
    idle_entries: usize,
    idle_sent: usize,
    idle_confirmed: usize,
    idle_skipped: usize,
    skip_reasons: OrderedMap<String, u64>,
    recall: Recall,
}

impl Logs {
    fn new() -> Logs {
        Logs {
            hooks: OrderedMap::default(),
            cache_ratio: Vec::new(),
            hourly: OrderedMap::default(),
            minute: OrderedMap::default(),
            idle_entries: 0,
            idle_sent: 0,
            idle_confirmed: 0,
            idle_skipped: 0,
            skip_reasons: OrderedMap::default(),
            recall: Recall::default(),
        }
    }

    fn visit(&mut self, entry: &Value) -> Result<(), Crash> {
        let hook_raw = field_or(entry, "hook", text("unknown"))?;
        let result = field_or(entry, "result", text("unknown"))?;
        let entry_ts_raw = field_or(entry, "ts", Value::Null)?;
        let entry_ts = numeric(&entry_ts_raw);
        let hook = Key::of(&hook_raw)?;
        let result_key = Key::of(&result)?;
        let stat = self.hooks.or_insert_with(hook.norm.clone(), || HookStat {
            text: hook.text.clone(),
            total: 0,
            results: OrderedMap::default(),
            errors: 0,
            last_ts: None,
            last_error: None,
        });
        stat.total += 1;
        note_last_ts(stat, entry_ts.as_ref());
        bump(&mut stat.results, &result_key);
        if ERROR_RESULTS.iter().any(|r| is_str(&result, r)) {
            note_error(stat, entry, &entry_ts_raw)?;
        }
        self.note_cache_ratio(entry, &result, entry_ts.as_ref())?;
        if let Some(ts) = &entry_ts {
            self.note_activity(&ts.num, &hook)?;
        }
        if is_str(&hook_raw, "idle-compact") {
            self.note_idle(&result);
        }
        self.recall.note(entry);
        Ok(())
    }

    fn note_cache_ratio(
        &mut self,
        entry: &Value,
        result: &Value,
        ts: Option<&Numeric>,
    ) -> Result<(), Crash> {
        if !is_str(result, "skipped-cache") {
            return Ok(());
        }
        let Some(ratio) = numeric_opt(field(entry, "cache_ratio")?) else {
            return Ok(());
        };
        if let Some(ts) = ts {
            let point = dict(vec![("ts", ts.raw.clone()), ("ratio", ratio.raw)]);
            self.cache_ratio.push((ts.num.clone(), point));
        }
        Ok(())
    }

    fn note_activity(&mut self, ts: &Num, hook: &Key) -> Result<(), Crash> {
        let (hour, minute) = activity_keys(ts)?;
        bump(self.hourly.or_insert_with(hour, OrderedMap::default), hook);
        bump(
            self.minute.or_insert_with(minute, OrderedMap::default),
            hook,
        );
        Ok(())
    }

    fn note_idle(&mut self, result: &Value) {
        self.idle_entries += 1;
        let skipped = matches!(result, Value::Str(r) if r.starts_with("skipped"));
        if is_str(result, "sent") {
            self.idle_sent += 1;
        } else if is_str(result, "compact-confirmed") {
            self.idle_confirmed += 1;
        } else if skipped {
            self.idle_skipped += 1;
        }
        let listed = SKIP_RESULTS.iter().any(|r| is_str(result, r));
        if let (true, Value::Str(reason)) = (skipped || listed, result) {
            *self.skip_reasons.or_insert_with(reason.clone(), || 0) += 1;
        }
    }

    fn hooks_value(&self) -> Value {
        Value::Dict(
            self.hooks
                .iter()
                .map(|(_, stat)| (stat.text.clone(), stat.to_value()))
                .collect(),
        )
    }
}

/// `_note_last_ts`: keep the newest numeric timestamp seen for a hook.
fn note_last_ts(stat: &mut HookStat, ts: Option<&Numeric>) {
    let Some(ts) = ts else {
        return;
    };
    let newer = stat
        .last_ts
        .as_ref()
        .is_none_or(|known| ts.num.gt(&known.num));
    if newer {
        stat.last_ts = Some(ts.clone());
    }
}

fn note_error(stat: &mut HookStat, entry: &Value, entry_ts: &Value) -> Result<(), Crash> {
    stat.errors += 1;
    let message = field_or(entry, "error", text("Unknown error"))?;
    let replace = match &stat.last_error {
        None => true,
        Some((_, known)) => match (numeric(entry_ts), numeric(known)) {
            (Some(now), Some(before)) => now.num.gt(&before.num),
            _ => false,
        },
    };
    if replace {
        stat.last_error = Some((message, entry_ts.clone()));
    }
    Ok(())
}

fn activity_value(map: &OrderedMap<String, OrderedMap<Norm, (String, u64)>>) -> Value {
    Value::Dict(map.iter().map(|(k, v)| (k.clone(), counts(v))).collect())
}

/// `_is_sorted_by_ts`: only neighbours that are both numbers are compared.
fn is_sorted(keys: &[Option<Num>]) -> bool {
    keys.windows(2).all(|pair| match (&pair[0], &pair[1]) {
        (Some(prev), Some(curr)) => !curr.lt(prev),
        _ => true,
    })
}

fn sort_by_num(items: &mut Vec<(Num, Value)>) {
    let keys: Vec<Option<Num>> = items.iter().map(|(k, _)| Some(k.clone())).collect();
    if !is_sorted(&keys) {
        stable_sort(items, &|a: &(Num, Value), b: &(Num, Value)| a.0.lt(&b.0));
    }
}

/// `compact_events.sort(key=ts)`: a `ts` that is not a number sorts only among strings; any
/// other mix raises, as comparing it with a number does in Python.
fn sort_events(items: &mut Vec<(Value, Value)>) -> Result<(), Crash> {
    let keys: Vec<Option<Num>> = items.iter().map(|(k, _)| Num::of(k)).collect();
    if is_sorted(&keys) {
        return Ok(());
    }
    if keys.iter().all(Option::is_some) {
        stable_sort(
            items,
            &|a: &(Value, Value), b: &(Value, Value)| matches!((Num::of(&a.0), Num::of(&b.0)), (Some(x), Some(y)) if x.lt(&y)),
        );
        return Ok(());
    }
    if items.iter().all(|(k, _)| matches!(k, Value::Str(_))) {
        stable_sort(
            items,
            &|a: &(Value, Value), b: &(Value, Value)| match (&a.0, &b.0) {
                (Value::Str(x), Value::Str(y)) => x < y,
                _ => false,
            },
        );
        return Ok(());
    }
    Err(Crash)
}

fn sort_trajectory(points: &mut Vec<Point>) {
    let keys: Vec<Option<Num>> = points.iter().map(|p| Some(p.ts.num.clone())).collect();
    if points.len() > 1 && !is_sorted(&keys) {
        stable_sort(points, &|a: &Point, b: &Point| a.ts.num.lt(&b.ts.num));
    }
}

fn add_post_compaction_points(o: &mut Outcomes) {
    for (sid, (ts, post)) in o.last_compaction.iter() {
        let Some(points) = o.trajectories.get_mut(sid) else {
            continue;
        };
        let Some(last) = points.last() else { continue };
        let post_num = Num::Int(post.clone());
        if ts.num.ge(&last.ts.num) && post_num.lt(&last.tokens.num) {
            points.push(Point {
                ts: ts.clone(),
                tokens: computed(post_num),
            });
        }
    }
}

fn point_value(p: &Point) -> Value {
    dict(vec![
        ("ts", p.ts.raw.clone()),
        ("tokens", p.tokens.raw.clone()),
    ])
}

fn session_label(cwd: &Value) -> Result<String, Crash> {
    let Value::Str(path) = cwd else {
        return Err(Crash);
    };
    let trimmed = path.trim_end_matches('/');
    Ok(trimmed.rsplit('/').next().unwrap_or("").to_string())
}

struct Liveness {
    live: Vec<String>,
    status: Vec<(String, Value)>,
}

fn session_age(o: &Outcomes, sid: &String, last: &Point, now: f64) -> Result<Num, Crash> {
    let seen = o.last_seen.get(sid).map_or(small(0), |s| s.num.clone());
    let last_ts = if seen.gt(&last.ts.num) {
        seen
    } else {
        last.ts.num.clone()
    };
    Num::Float(now).sub(&last_ts)
}

/// A session a kept file names is listed however old; only the age rule drops one when closing cannot be trusted.
fn session_liveness(sid: &str, age: &Num, state: &SessionState) -> Option<&'static str> {
    if state.ended.contains(sid) {
        return None;
    }
    if state.busy.contains(sid) {
        return Some("active");
    }
    if state
        .named
        .as_ref()
        .is_some_and(|named| !named.contains(sid))
    {
        return age
            .le(&small(CLOSED_SESSION_SHOW_SECONDS))
            .then_some("closed");
    }
    if state.idle.contains(sid) {
        return Some("idle");
    }
    if state.named.is_none() && !age.le(&small(LIVE_SESSION_MAX_AGE_SECONDS)) {
        return None;
    }
    Some(if age.gt(&small(IDLE_SESSION_THRESHOLD_SECONDS)) {
        "idle"
    } else {
        "active"
    })
}

fn classify_sessions(o: &Outcomes, now: f64) -> Result<Liveness, Crash> {
    let state = session_state(now);
    let mut live = Vec::new();
    let mut status = Vec::new();
    for (sid, points) in o.trajectories.iter() {
        let Some(last) = points.last() else { continue };
        let age = session_age(o, sid, last, now)?;
        if let Some(label) = session_liveness(sid, &age, &state) {
            live.push(sid.clone());
            status.push((sid.clone(), text(label)));
        }
    }
    Ok(Liveness { live, status })
}

fn session_labels(o: &Outcomes, live: &[String]) -> Result<Value, Crash> {
    let mut labels = Vec::new();
    for (sid, (_, cwd)) in o.cwds.iter() {
        if live.contains(sid) {
            let label = session_label(cwd)?;
            labels.push((
                sid.clone(),
                text(if label.is_empty() { sid } else { &label }),
            ));
        }
    }
    Ok(Value::Dict(labels))
}

fn explicit_marker(mark: &Mark, points: &[Point]) -> Result<Marker, Crash> {
    let known =
        numeric(&mark.post).is_some_and(|p| p.num.is_positive() && p.num.lt(&mark.before.num));
    let after = if known {
        mark.post.clone()
    } else {
        next_lower_reading(points, &mark.ts.num, &mark.before.num)?
    };
    Ok(Marker {
        ts: mark.ts.num.clone(),
        by_ctx_guard: true,
        sid: mark.sid.clone(),
        pairs: vec![
            ("session_id".into(), text(&mark.sid)),
            ("ts".into(), mark.ts.raw.clone()),
            ("before".into(), mark.before.raw.clone()),
            ("after".into(), after),
            ("by".into(), text("ctx-guard")),
        ],
    })
}

fn next_lower_reading(points: &[Point], ts: &Num, before: &Num) -> Result<Value, Crash> {
    let Some(later) = points.iter().find(|p| p.ts.num.gt(ts)) else {
        return Ok(Value::Null);
    };
    let drop = before.sub(&later.tokens.num)?;
    if drop.lt(&small(IMPLICIT_COMPACT_MIN_DROP)) {
        return Ok(Value::Null);
    }
    Ok(later.tokens.raw.clone())
}

fn implicit_marker(ic: &Implicit) -> Marker {
    Marker {
        ts: ic.start_ts.num.clone(),
        by_ctx_guard: false,
        sid: ic.sid.clone(),
        pairs: vec![
            ("session_id".into(), text(&ic.sid)),
            ("ts".into(), ic.start_ts.raw.clone()),
            ("before".into(), int(&ic.before)),
            ("after".into(), int(&ic.after)),
            ("by".into(), Value::Null),
        ],
    }
}

pub fn sort_markers(markers: &mut Vec<Marker>) {
    stable_sort(markers, &|a: &Marker, b: &Marker| a.ts.lt(&b.ts));
}

fn compaction_markers(
    o: &Outcomes,
    implicit: &[Implicit],
    live: &[String],
) -> Result<Vec<Marker>, Crash> {
    let mut markers = Vec::new();
    for mark in &o.marks {
        if live.contains(&mark.sid) {
            let points = o.trajectories.get(&mark.sid).map_or(&[][..], |p| &p[..]);
            markers.push(explicit_marker(mark, points)?);
        }
    }
    for ic in implicit {
        if live.contains(&ic.sid) {
            markers.push(implicit_marker(ic));
        }
    }
    sort_markers(&mut markers);
    Ok(markers)
}

struct Summary {
    avg_savings: BigInt,
    max_savings: BigInt,
    avg_tokens: BigInt,
    max_tokens: Value,
}

fn summarize(o: &Outcomes) -> Result<Summary, Crash> {
    let avg_savings = match o.savings.len() {
        0 => BigInt::zero(),
        n => {
            let mean = o.total_savings.div_to_f64(n as u64).ok_or(Crash)?;
            Num::Float(mean).round()?
        }
    };
    let max_savings = o
        .savings
        .iter()
        .fold(None, |best: Option<&BigInt>, s| match best {
            Some(b) if s <= b => Some(b),
            _ => Some(s),
        });
    let nums: Vec<Num> = o.token_values.iter().map(|t| t.num.clone()).collect();
    let avg_tokens = match nums.len() {
        0 => BigInt::zero(),
        n => Num::Float(py_sum(&nums)?.div_count(n)?).round()?,
    };
    let max_tokens =
        py_max(&nums).map_or(Value::Int("0".into()), |at| o.token_values[at].raw.clone());
    Ok(Summary {
        avg_savings,
        max_savings: max_savings.cloned().unwrap_or_else(BigInt::zero),
        avg_tokens,
        max_tokens,
    })
}

fn confirmation_rate(logs: &Logs) -> Value {
    if logs.idle_sent == 0 {
        return Value::Int("0".into());
    }
    let rate = logs.idle_confirmed as f64 / logs.idle_sent as f64 * 100.0;
    Num::Float(rate).round_tenths().to_value()
}

/// `datetime.now(timezone.utc).isoformat()`.
pub fn utc_now_iso() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as i64;
    let micros = now.subsec_micros();
    let (y, m, d) = ord_to_ymd(secs.div_euclid(86_400) + 719_163);
    let rest = secs.rem_euclid(86_400);
    let clock = format!("{:02}:{:02}:{:02}", rest / 3600, rest / 60 % 60, rest % 60);
    let fraction = if micros == 0 {
        String::new()
    } else {
        format!(".{micros:06}")
    };
    format!("{y:04}-{m:02}-{d:02}T{clock}{fraction}+00:00")
}

struct Parts {
    o: Outcomes,
    logs: Logs,
    deduped: Vec<Implicit>,
    summary: Summary,
    log_count: usize,
    outcome_count: usize,
}

fn stats_value(p: &Parts) -> Vec<(String, Value)> {
    let events: Vec<Value> = p.deduped[p.deduped.len().saturating_sub(20)..]
        .iter()
        .map(Implicit::to_value)
        .collect();
    let skip_reasons = Value::Dict(
        p.logs
            .skip_reasons
            .iter()
            .map(|(k, n)| (k.clone(), count(*n as usize)))
            .collect(),
    );
    let pairs = vec![
        ("generated_at", text(&utc_now_iso())),
        ("log_entries", count(p.log_count)),
        ("session_outcomes", count(p.outcome_count)),
        ("hooks", p.logs.hooks_value()),
        (
            "tokens",
            dict(vec![
                ("avg", int(&p.summary.avg_tokens)),
                ("max", p.summary.max_tokens.clone()),
                ("data_points", count(p.o.token_values.len())),
            ]),
        ),
        (
            "compaction",
            dict(vec![
                ("total_compacted", count(p.o.compacted_count)),
                ("total_savings", int(&p.o.total_savings)),
                ("avg_savings", int(&p.summary.avg_savings)),
                ("max_savings", int(&p.summary.max_savings)),
                ("savings_data_points", count(p.o.savings.len())),
                ("events", Value::List(events)),
            ]),
        ),
        (
            "idle_compact",
            dict(vec![
                ("total_invocations", count(p.logs.idle_entries)),
                ("sent", count(p.logs.idle_sent)),
                ("confirmed", count(p.logs.idle_confirmed)),
                ("skipped", count(p.logs.idle_skipped)),
                ("confirmation_rate", confirmation_rate(&p.logs)),
                ("skip_reasons", skip_reasons),
            ]),
        ),
        (
            "thresholds",
            dict(vec![
                ("threshold", p.o.threshold.clone()),
                ("ceiling", p.o.ceiling.clone()),
            ]),
        ),
        ("recall", p.logs.recall.to_value()),
    ];
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn trajectories_value(o: &Outcomes, live: &[String]) -> Value {
    Value::Dict(
        live.iter()
            .filter_map(|sid| o.trajectories.get(sid).map(|p| (sid.clone(), p)))
            .map(|(sid, points)| (sid, Value::List(points.iter().map(point_value).collect())))
            .collect(),
    )
}

fn timeline_value(p: &Parts, liveness: &Liveness) -> Result<Vec<(String, Value)>, Crash> {
    let live = &liveness.live;
    let list = |items: &[(Num, Value)]| Value::List(items.iter().map(|(_, v)| v.clone()).collect());
    let session_ids = Value::Dict(
        live.iter()
            .map(|sid| (sid.clone(), text(p.o.full_ids.get(sid).map_or("", |s| s))))
            .collect(),
    );
    let thresholds = Value::Dict(
        live.iter()
            .filter_map(|sid| p.o.thresholds.get(sid).map(|t| (sid.clone(), t)))
            .map(|(sid, (t, c))| {
                (
                    sid,
                    dict(vec![("threshold", t.clone()), ("ceiling", c.clone())]),
                )
            })
            .collect(),
    );
    let events = Value::List(p.o.compact_events.iter().map(|(_, v)| v.clone()).collect());
    let pairs = vec![
        ("token_timeline", list(&p.o.token_timeline)),
        ("compact_events", events),
        ("cache_ratio_timeline", list(&p.logs.cache_ratio)),
        ("session_trajectories", trajectories_value(&p.o, live)),
        ("session_ids", session_ids),
        ("compaction_markers", Value::List(Vec::new())),
        ("session_labels", session_labels(&p.o, live)?),
        ("session_thresholds", thresholds),
        ("session_status", Value::Dict(liveness.status.clone())),
        ("hourly_activity", activity_value(&p.logs.hourly)),
        ("minute_activity", activity_value(&p.logs.minute)),
    ];
    Ok(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn sessions(o: &Outcomes) -> Vec<Session> {
    o.trajectories
        .iter()
        .filter_map(|(sid, points)| {
            let first = points.first()?;
            let id = o.full_ids.get(sid)?;
            Some(Session {
                sid: sid.clone(),
                id: id.clone(),
                since: first.ts.num.clone(),
            })
        })
        .collect()
}

fn live_sessions(o: &Outcomes, live: &[String]) -> Vec<(String, String, Num)> {
    live.iter()
        .map(|sid| {
            let full = o.full_ids.get(sid).cloned().unwrap_or_default();
            let first = o
                .trajectories
                .get(sid)
                .and_then(|p| p.first())
                .map_or(small(0), |p| p.ts.num.clone());
            (sid.clone(), full, first)
        })
        .collect()
}

fn read_outcomes(outcomes: &[Value]) -> Result<Outcomes, Crash> {
    let mut o = Outcomes::new();
    for outcome in outcomes {
        o.visit(outcome)?;
    }
    Ok(o)
}

fn read_logs(entries: &[Value]) -> Result<Logs, Crash> {
    let mut logs = Logs::new();
    for entry in entries {
        logs.visit(entry)?;
    }
    Ok(logs)
}

fn fold_in_implicit(o: &mut Outcomes, absorbed: &[(usize, BigInt)], deduped: &[Implicit]) {
    for (index, saved) in absorbed {
        o.total_savings = o.total_savings.add(saved);
        o.savings.push(saved.clone());
        o.logged[*index].saved = Some(saved.clone());
    }
    for ic in deduped {
        o.total_savings = o.total_savings.add(&ic.saved);
        o.savings.push(ic.saved.clone());
    }
    o.compacted_count += deduped.len();
    o.logged.extend(deduped.iter().map(|ic| Logged {
        sid: Some(ic.sid.clone()),
        saved: Some(ic.saved.clone()),
    }));
}

fn sort_timelines(o: &mut Outcomes, logs: &mut Logs) -> Result<(), Crash> {
    sort_by_num(&mut o.token_timeline);
    sort_events(&mut o.compact_events)?;
    sort_by_num(&mut logs.cache_ratio);
    for (_, points) in o.trajectories.iter_mut() {
        sort_trajectory(points);
    }
    add_post_compaction_points(o);
    Ok(())
}

/// `compute_dashboard_data`: stats and timeline from the log entries and session outcomes.
/// Append a current point from each session's transcript tail, before liveness
/// classification, so a session whose last Stop was long ago still counts as
/// live when its transcript was just written.
fn append_live_tails(o: &mut Outcomes, projects: &Path) {
    let ids: Vec<(String, String)> = o
        .full_ids
        .iter()
        .map(|(sid, full)| (sid.clone(), full.clone()))
        .collect();
    for (sid, full) in ids {
        let Some(path) = crate::live::find_transcript(projects, &full) else {
            continue;
        };
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        let Ok(mtime) = modified.duration_since(UNIX_EPOCH) else {
            continue;
        };
        let mtime = mtime.as_secs_f64();
        let Some(points) = o.trajectories.get_mut(&sid) else {
            continue;
        };
        if points
            .last()
            .is_some_and(|p| p.ts.num.to_f64().is_ok_and(|ts| mtime <= ts))
        {
            continue;
        }
        if let Some(tokens) = live_tail_tokens(&path) {
            points.push(Point {
                ts: computed(Num::Float(mtime)),
                tokens: computed(Num::small(tokens)),
            });
        }
    }
}

/// Latest main-thread token count in the last 2 MB of a transcript, or `None`
/// when no usage line is in the tail. A compact boundary after the last call
/// reads as 0, matching the Python snapshot.
fn live_tail_tokens(path: &Path) -> Option<i64> {
    let size = std::fs::metadata(path).ok()?.len();
    let mut file = File::open(path).ok()?;
    let start = size.saturating_sub(2_000_000);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut data = Vec::new();
    file.read_to_end(&mut data).ok()?;
    if start > 0 {
        if let Some(nl) = data.iter().position(|b| *b == b'\n') {
            data.drain(..=nl);
        }
    }
    for raw in data.split(|b| *b == b'\n').rev() {
        if raw.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        let Ok(Some(Value::Dict(entry))) = parse_line(raw, TRANSCRIPT_LINE_DEPTH) else {
            continue;
        };
        let entry = Value::Dict(entry);
        let is_boundary = field(&entry, "isCompactSummary")
            .ok()
            .flatten()
            .is_some_and(|v| matches!(v, Value::Bool(true)))
            || (is_str(
                field(&entry, "type").ok().flatten().unwrap_or(&Value::Null),
                "system",
            ) && is_str(
                field(&entry, "subtype")
                    .ok()
                    .flatten()
                    .unwrap_or(&Value::Null),
                "compact_boundary",
            ));
        if is_boundary {
            return Some(0);
        }
        let Some(Value::Dict(message)) = field(&entry, "message").ok().flatten() else {
            continue;
        };
        let message = Value::Dict(message.clone());
        if field(&entry, "isSidechain")
            .ok()
            .flatten()
            .is_some_and(|v| matches!(v, Value::Bool(true)))
        {
            continue;
        }
        if is_str(
            field(&message, "model")
                .ok()
                .flatten()
                .unwrap_or(&Value::Null),
            "<synthetic>",
        ) {
            continue;
        }
        let Some(Value::Dict(usage)) = field(&message, "usage").ok().flatten() else {
            continue;
        };
        let usage = Value::Dict(usage.clone());
        let mut total: i64 = 0;
        for key in [
            "input_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
        ] {
            if let Some(Value::Int(digits)) = field(&usage, key).ok().flatten() {
                total += digits.parse::<i64>().unwrap_or(0);
            }
        }
        if total > 0 {
            return Some(total);
        }
    }
    None
}

pub fn compute(
    log_entries: &[Value],
    outcomes: &[Value],
    projects: &Path,
) -> Result<Computed, Crash> {
    let mut o = read_outcomes(outcomes)?;
    append_live_tails(&mut o, projects);
    let implicit = implicit_compactions(&mut o.points)?;
    let Deduped {
        kept: deduped,
        absorbed,
    } = dedupe(implicit, &o.priced_ts, &o.unpriced_ts)?;
    fold_in_implicit(&mut o, &absorbed, &deduped);
    let summary = summarize(&o)?;
    let mut logs = read_logs(log_entries)?;
    sort_timelines(&mut o, &mut logs)?;
    let liveness = classify_sessions(&o, now_secs())?;
    let markers = compaction_markers(&o, &deduped, &liveness.live)?;
    let parts = Parts {
        o,
        logs,
        deduped,
        summary,
        log_count: log_entries.len(),
        outcome_count: outcomes.len(),
    };
    Ok(Computed {
        stats: stats_value(&parts),
        timeline: timeline_value(&parts, &liveness)?,
        markers,
        live: live_sessions(&parts.o, &liveness.live),
        sessions: sessions(&parts.o),
        logged: parts.o.logged,
    })
}
