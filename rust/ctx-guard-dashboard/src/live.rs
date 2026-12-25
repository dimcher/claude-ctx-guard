use crate::bigint::BigInt;
use crate::compute::{compute, saved_tokens, sort_markers, Computed, Logged, Marker, Session};
use crate::config::{configured_thresholds, Paths};
use crate::isotime::iso_seconds;
use crate::jsonl::{parse_line, split_lines, JsonlCache, TRANSCRIPT_LINE_DEPTH};
use crate::num::Num;
use crate::values::{count, dict, field, get_key_mut, int, is_str, numeric, set_key};
use crate::Crash;
use ctx_guard_common::pyjson::{py_float_repr, Value};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const CTX_GUARD_MATCH_SECONDS: i64 = 600;

/// The log entries and session outcomes for one request.
type Window = (Arc<Vec<Value>>, Arc<Vec<Value>>);

/// Everything the server keeps between requests: the log caches and the transcript readers.
pub struct Store {
    state_dir: PathBuf,
    projects_dir: PathBuf,
    paths: Paths,
    module_path: PathBuf,
    log: JsonlCache,
    outcomes: JsonlCache,
    transcripts: HashMap<String, Option<Transcript>>,
}

/// One compact_boundary record of a transcript.
#[derive(Clone)]
struct Boundary {
    ts: f64,
    before: Value,
    after: Value,
    trigger: Value,
    seconds: BigInt,
}

/// `TranscriptCompactions`: compaction records of one transcript, read as it grows.
struct Transcript {
    path: PathBuf,
    offset: u64,
    found: Vec<Boundary>,
}

impl Store {
    pub fn new(home: &Path, module_path: PathBuf) -> Store {
        let state_dir = home.join(".claude").join("context-guard");
        Store {
            projects_dir: home.join(".claude").join("projects"),
            paths: Paths::new(home),
            module_path,
            log: JsonlCache::new(state_dir.join("log.jsonl")),
            outcomes: JsonlCache::new(state_dir.join("session-outcomes.jsonl")),
            transcripts: HashMap::new(),
            state_dir,
        }
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    pub fn module_path(&self) -> &Path {
        &self.module_path
    }

    /// `load_window(days)`.
    fn load_window(&mut self, days: u64) -> Result<Window, Crash> {
        let log = filter_recent(self.log.records(&self.state_dir)?, days)?;
        let outcomes = filter_recent(self.outcomes.records(&self.state_dir)?, days)?;
        Ok((log, outcomes))
    }

    /// `live_dashboard_data(*load_window(days))` as its stats and timeline dicts.
    pub fn live_data(&mut self, days: u64) -> Result<(Value, Value), Crash> {
        let (log, outcomes) = self.load_window(days)?;
        let mut data = compute(&log, &outcomes)?;
        self.apply_configured_thresholds(&mut data.stats);
        self.apply_transcript_compactions(&mut data)?;
        self.apply_live_tail(&mut data);
        let saved = self.compaction_savings(&data.sessions, &data.logged)?;
        apply_compaction_totals(&mut data.stats, &saved)?;
        Ok((Value::Dict(data.stats), Value::Dict(data.timeline)))
    }

    fn apply_configured_thresholds(&self, stats: &mut [(String, Value)]) {
        let present = std::fs::read(&self.module_path).is_ok();
        let current = configured_thresholds(&self.paths, present);
        let Some(Value::Dict(lines)) = get_key_mut(stats, "thresholds") else {
            return;
        };
        for (name, value) in current {
            match lines.iter_mut().find(|(k, _)| k == name) {
                Some(slot) => slot.1 = value.to_value(),
                None => lines.push((name.to_string(), value.to_value())),
            }
        }
    }

    /// `transcript_compactions(session_id)`: `None` when the transcript cannot be found.
    fn transcript_compactions(&mut self, session_id: &str) -> Result<Option<Vec<Boundary>>, Crash> {
        let known = self
            .transcripts
            .get(session_id)
            .is_some_and(Option::is_some);
        if !known {
            let reader = find_transcript(&self.projects_dir, session_id).map(Transcript::new);
            self.transcripts.insert(session_id.to_string(), reader);
        }
        match self.transcripts.get_mut(session_id) {
            Some(Some(reader)) => reader.records().map(Some),
            _ => Ok(None),
        }
    }

    fn apply_transcript_compactions(&mut self, data: &mut Computed) -> Result<(), Crash> {
        let mut merged = Vec::new();
        for (sid, full, since) in data.live.clone() {
            let own: Vec<Marker> = data
                .markers
                .iter()
                .filter(|m| m.sid == sid)
                .cloned()
                .collect();
            match self.transcript_compactions(&full)? {
                None => merged.extend(own),
                Some(records) => merged.extend(session_markers(&sid, &records, &own, &since)?),
            }
        }
        sort_markers(&mut merged);
        let markers = Value::List(merged.iter().map(Marker::to_value).collect());
        set_key(&mut data.timeline, "compaction_markers", markers);
        Ok(())
    }

    /// Append a current point from each live session's transcript tail, so the
    /// popover shows the latest call instead of the last Stop-hook snapshot.
    fn apply_live_tail(&mut self, data: &mut Computed) {
        let Some(Value::Dict(trajectories)) =
            get_key_mut(&mut data.timeline, "session_trajectories")
        else {
            return;
        };
        for (sid, full, _) in data.live.clone() {
            let Some(path) = find_transcript(&self.projects_dir, &full) else {
                continue;
            };
            let Ok(metadata) = std::fs::metadata(&path) else {
                continue;
            };
            let Ok(modified) = metadata.modified() else {
                continue;
            };
            let Ok(mtime) = modified.duration_since(std::time::UNIX_EPOCH) else {
                continue;
            };
            let mtime = mtime.as_secs_f64();
            let Some((_, Value::List(points))) = trajectories.iter_mut().find(|(k, _)| *k == sid)
            else {
                continue;
            };
            let last_ts = points.last().and_then(|p| {
                field(p, "ts")
                    .ok()
                    .flatten()
                    .and_then(numeric)
                    .and_then(|n| n.num.to_f64().ok())
            });
            if last_ts.is_some_and(|ts| mtime <= ts) {
                continue;
            }
            if let Some(tokens) = live_tail_tokens(&path) {
                points.push(dict(vec![
                    ("ts", Num::Float(mtime).to_value()),
                    ("tokens", Num::small(tokens).to_value()),
                ]));
            }
        }
    }

    fn session_savings(
        &mut self,
        session: &Session,
        logged: &[Logged],
    ) -> Result<Vec<Option<BigInt>>, Crash> {
        let Some(records) = self.transcript_compactions(&session.id)? else {
            return Ok(logged_for(logged, |sid| sid == Some(session.sid.as_str())));
        };
        let mut saved = Vec::new();
        for record in records
            .iter()
            .filter(|r| Num::Float(r.ts).ge(&session.since))
        {
            saved.push(saved_tokens(&record.before, &record.after)?);
        }
        Ok(saved)
    }

    fn compaction_savings(
        &mut self,
        sessions: &[Session],
        logged: &[Logged],
    ) -> Result<Vec<Option<BigInt>>, Crash> {
        let mut found = Vec::new();
        for session in sessions {
            found.extend(self.session_savings(session, logged)?);
        }
        let known = |sid: Option<&str>| sid.is_some_and(|s| sessions.iter().any(|x| x.sid == s));
        found.extend(logged_for(logged, |sid| !known(sid)));
        Ok(found)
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

fn logged_for(logged: &[Logged], keep: impl Fn(Option<&str>) -> bool) -> Vec<Option<BigInt>> {
    logged
        .iter()
        .filter(|c| keep(c.sid.as_deref()))
        .map(|c| c.saved.clone())
        .collect()
}

/// `filter_recent(records, days)`.
fn filter_recent(records: Arc<Vec<Value>>, days: u64) -> Result<Arc<Vec<Value>>, Crash> {
    if days == 0 {
        return Ok(records);
    }
    let cutoff = Num::Float(ctx_guard_common::now_secs() - (days * 86400) as f64);
    let mut kept = Vec::new();
    for record in records.iter() {
        let recent = record
            .get("ts")
            .and_then(Num::of)
            .is_some_and(|ts| ts.ge(&cutoff));
        if recent {
            kept.push(record.clone());
        }
    }
    Ok(Arc::new(kept))
}

fn total_of(known: &[BigInt]) -> BigInt {
    known.iter().fold(BigInt::zero(), |sum, n| sum.add(n))
}

/// `apply_compaction_totals`: replace the compaction counts in place.
fn apply_compaction_totals(
    stats: &mut [(String, Value)],
    saved: &[Option<BigInt>],
) -> Result<(), Crash> {
    let known: Vec<BigInt> = saved
        .iter()
        .flatten()
        .filter(|n| !n.is_zero())
        .cloned()
        .collect();
    let total = total_of(&known);
    let average = if known.is_empty() {
        BigInt::zero()
    } else {
        let mean = total.div_to_f64(known.len() as u64).ok_or(Crash)?;
        Num::Float(mean).round()?
    };
    let max = known.iter().max().cloned().unwrap_or_else(BigInt::zero);
    let Some(Value::Dict(compaction)) = get_key_mut(stats, "compaction") else {
        return Err(Crash);
    };
    let updates = [
        ("total_compacted", count(saved.len())),
        ("total_savings", int(&total)),
        ("avg_savings", int(&average)),
        ("max_savings", int(&max)),
        ("savings_data_points", count(known.len())),
    ];
    for (key, value) in updates {
        set_key(compaction, key, value);
    }
    Ok(())
}

fn within_match(a: &Num, b: &Num) -> Result<bool, Crash> {
    Ok(a.sub(b)?.abs().le(&Num::small(CTX_GUARD_MATCH_SECONDS)))
}

fn who_compacted(record: &Boundary, sends: &[Num]) -> Result<&'static str, Crash> {
    if matches!(&record.trigger, Value::Str(t) if t == "auto") {
        return Ok("auto");
    }
    let ts = Num::Float(record.ts);
    for send in sends {
        if within_match(&ts, send)? {
            return Ok("ctx-guard");
        }
    }
    Ok("manual")
}

fn exact_marker(sid: &str, record: &Boundary, sends: &[Num]) -> Result<Marker, Crash> {
    let by = who_compacted(record, sends)?;
    let pairs = vec![
        ("ts".to_string(), Value::Float(record.ts)),
        ("before".to_string(), record.before.clone()),
        ("after".to_string(), record.after.clone()),
        ("trigger".to_string(), record.trigger.clone()),
        ("seconds".to_string(), int(&record.seconds)),
        ("session_id".to_string(), Value::Str(sid.to_string())),
        ("by".to_string(), Value::Str(by.to_string())),
    ];
    Ok(Marker {
        ts: Num::Float(record.ts),
        by_ctx_guard: by == "ctx-guard",
        sid: sid.to_string(),
        pairs,
    })
}

fn is_number(value: &Value) -> bool {
    matches!(value, Value::Bool(_) | Value::Int(_) | Value::Float(_))
}

/// `_session_markers` followed by `_logged_not_in_transcript`.
fn session_markers(
    sid: &str,
    records: &[Boundary],
    own: &[Marker],
    since: &Num,
) -> Result<Vec<Marker>, Crash> {
    let sends: Vec<Num> = own
        .iter()
        .filter(|m| m.by_ctx_guard)
        .map(|m| m.ts.clone())
        .collect();
    let mut exact = Vec::new();
    for record in records {
        if Num::Float(record.ts).ge(since) && is_number(&record.before) {
            exact.push(exact_marker(sid, record, &sends)?);
        }
    }
    let mut pending = Vec::new();
    for marker in own.iter().filter(|m| m.by_ctx_guard) {
        let mut seen = false;
        for e in &exact {
            if within_match(&marker.ts, &e.ts)? {
                seen = true;
                break;
            }
        }
        if !seen {
            pending.push(marker.clone());
        }
    }
    exact.extend(pending);
    Ok(exact)
}

fn is_session_uuid(id: &str) -> bool {
    let groups: Vec<&str> = id.split('-').collect();
    let sizes = [8, 4, 4, 4, 12];
    groups.len() == 5
        && groups.iter().zip(sizes).all(|(group, size)| {
            group.len() == size
                && group
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

/// `_find_transcript`: the first `<project>/<id>.jsonl` under the projects folder, by name.
fn find_transcript(projects: &Path, session_id: &str) -> Option<PathBuf> {
    if !is_session_uuid(session_id) {
        return None;
    }
    let mut names: Vec<_> = std::fs::read_dir(projects)
        .ok()?
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    names.sort();
    let file = format!("{session_id}.jsonl");
    names
        .into_iter()
        .map(|name| projects.join(name).join(&file))
        .find(|path| std::fs::symlink_metadata(path).is_ok())
}

impl Transcript {
    fn new(path: PathBuf) -> Transcript {
        Transcript {
            path,
            offset: 0,
            found: Vec::new(),
        }
    }

    fn records(&mut self) -> Result<Vec<Boundary>, Crash> {
        let Ok(metadata) = std::fs::metadata(&self.path) else {
            return Ok(self.found.clone());
        };
        if metadata.len() < self.offset {
            self.offset = 0;
            self.found = Vec::new();
        }
        let Ok(chunk) = self.read_from_offset() else {
            return Ok(self.found.clone());
        };
        let end = chunk
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |at| at + 1);
        self.offset += end as u64;
        let mut fresh = Vec::new();
        for line in split_lines(&chunk[..end]) {
            if let Some(record) = boundary_record(line)? {
                fresh.push(record);
            }
        }
        self.found.extend(fresh);
        Ok(self.found.clone())
    }

    fn read_from_offset(&self) -> std::io::Result<Vec<u8>> {
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(self.offset))?;
        let mut chunk = Vec::new();
        file.read_to_end(&mut chunk)?;
        Ok(chunk)
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// `str(value)` for a timestamp; `None` for a list or dict, which never parses as a date.
fn timestamp_text(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::Null) => Some("None".to_string()),
        Some(Value::Str(text)) => Some(text.clone()),
        Some(Value::Int(digits)) => Some(digits.clone()),
        Some(Value::Float(number)) => Some(py_float_repr(*number)),
        Some(Value::Bool(flag)) => Some(if *flag { "True" } else { "False" }.to_string()),
        Some(Value::List(_) | Value::Dict(_)) => None,
    }
}

fn end_seconds(row: &Value) -> Result<Option<f64>, Crash> {
    match timestamp_text(row.get("timestamp")) {
        Some(text) => iso_seconds(&text.replace('Z', "+00:00")),
        None => Ok(None),
    }
}

/// `_duration_seconds`.
fn duration_seconds(duration: Option<&Value>) -> Result<f64, Crash> {
    let Some(number) = duration.and_then(Num::of) else {
        return Ok(0.0);
    };
    if !number.is_positive() {
        return Ok(0.0);
    }
    match number {
        Num::Int(n) => n.div_to_f64(1000).ok_or(Crash),
        Num::Float(f) => Ok(f / 1000.0),
    }
}

/// `_boundary_record`.
fn boundary_record(line: &[u8]) -> Result<Option<Boundary>, Crash> {
    if !contains(line, b"compact_boundary") {
        return Ok(None);
    }
    let Some(row) = parse_line(line, TRANSCRIPT_LINE_DEPTH)? else {
        return Ok(None);
    };
    if !matches!(&row, Value::Dict(_))
        || !matches!(row.get("subtype"), Some(Value::Str(s)) if s == "compact_boundary")
    {
        return Ok(None);
    }
    let meta = row.get("compactMetadata");
    let end = end_seconds(&row)?;
    let (Some(meta @ Value::Dict(_)), Some(end)) = (meta, end) else {
        return Ok(None);
    };
    let seconds = duration_seconds(meta.get("durationMs"))?;
    let field = |key: &str| meta.get(key).cloned().unwrap_or(Value::Null);
    Ok(Some(Boundary {
        ts: end - seconds,
        before: field("preTokens"),
        after: field("postTokens"),
        trigger: field("trigger"),
        seconds: Num::Float(seconds).round()?,
    }))
}

#[cfg(test)]
mod tests {
    use super::{boundary_record, is_session_uuid};

    #[test]
    fn reads_a_boundary_line() {
        let line = br#"{"subtype":"compact_boundary","timestamp":"2026-01-01T00:00:10Z","compactMetadata":{"durationMs":4000,"preTokens":90000,"postTokens":10000,"trigger":"manual"}}"#;
        let record = boundary_record(line).ok().flatten().unwrap();
        assert_eq!(record.ts, 1_767_225_606.0);
        assert_eq!(record.seconds.to_string(), "4");
        assert!(boundary_record(b"{\"subtype\":\"other\"}")
            .ok()
            .flatten()
            .is_none());
    }

    #[test]
    fn checks_session_ids_strictly() {
        assert!(is_session_uuid("0123abcd-0000-1111-2222-333344445555"));
        assert!(!is_session_uuid("0123ABCD-0000-1111-2222-333344445555"));
        assert!(!is_session_uuid("0123abcd-0000-1111-2222-333344445555\n"));
    }
}
