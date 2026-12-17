use std::path::Path;
use std::time::Instant;

use ctx_guard_common::hookenv::prune_spill;
use ctx_guard_common::pyjson::Value;
use recall_core::db::{
    chunk_entries, connected, index_once, marked_extent, prune_cheap, redactions_total, Connection,
    Entries,
};
use recall_core::error::{RecallError, Result};
use recall_core::text::ORIGIN_SPILL;

use serde_json::json;

use crate::scan::{self, Segment, MAX_SPILL_FILES};
use crate::state::{int, pending_int, state_dir_path, Pending, State, MAX_PENDING};
use crate::{log_event, RETRY_AFTER_PROMPTS};

const TRANSCRIPT_SOURCE: &str = "transcript";
const STATE_MAX_AGE_SECONDS: f64 = 14.0 * 24.0 * 3600.0;
const MAX_ATTEMPTS: i64 = 3;

fn identity_key(state: &State) -> String {
    let Some(saved @ Value::Dict(_)) = state.get("identity") else {
        return "none".to_string();
    };
    let inode = saved.get("inode").map_or("None".to_string(), py_text);
    let head = saved.get("head").map_or("None".to_string(), py_text);
    format!("{inode}-{}", head.chars().take(12).collect::<String>())
}

fn py_text(value: &Value) -> String {
    ctx_guard_common::pyobj::py_str(value)
}

fn merged_spills(state: &State, texts: &[(String, String)]) -> Vec<String> {
    let mut found = state.spills();
    let joined: Vec<&str> = texts.iter().map(|(_, text)| text.as_str()).collect();
    for path in scan::spill_paths(&joined.join("\n")) {
        if !found.contains(&path) {
            found.push(path);
        }
    }
    found.truncate(MAX_SPILL_FILES);
    found
}

fn index_spill_file(conn: &Connection, session: &str, path: &str, state: &State) -> Result<usize> {
    let Ok(body) = scan::read_spill(path) else {
        return Ok(0);
    };
    let entries = chunk_entries(path, ORIGIN_SPILL, &body);
    let key = format!("spill:{}:{path}", identity_key(state));
    index_once(conn, session, &key, &entries, 0, &state.project())
}

fn index_spills(
    conn: &Connection,
    session: &str,
    paths: Vec<String>,
    state: &State,
    deadline: Instant,
) -> Result<(usize, Vec<String>)> {
    let mut count = 0;
    let mut remaining = paths;
    while !remaining.is_empty() && Instant::now() < deadline {
        let path = remaining.remove(0);
        count += index_spill_file(conn, session, &path, state)?;
    }
    Ok((count, remaining))
}

fn segment_entries(segment: &Segment) -> Entries {
    let mut merged = Entries::default();
    for (origin, text) in &segment.texts {
        merged.absorb(chunk_entries(TRANSCRIPT_SOURCE, origin, text));
    }
    merged
}

fn indexed_part(
    conn: &Connection,
    session: &str,
    transcript: &Path,
    mut state: State,
    line_start: i64,
    deadline: Instant,
) -> Result<(State, usize)> {
    let offset = state.int_field("index_offset");
    let key = format!("t:{}:{offset}", identity_key(&state));
    if let Some(known) = marked_extent(conn, session, &key)? {
        let segment = scan::segment_texts(transcript, offset, known, deadline)?;
        state.set("index_offset", int(known));
        state.set_spills(merged_spills(&state, &segment.texts));
        return Ok((state, 0));
    }
    let segment = scan::segment_texts(transcript, offset, line_start, deadline)?;
    if segment.reached <= offset {
        return Ok((state, 0));
    }
    let entries = segment_entries(&segment);
    let chunks = index_once(
        conn,
        session,
        &key,
        &entries,
        segment.reached,
        &state.project(),
    )?;
    state.set("index_offset", int(segment.reached));
    state.set_spills(merged_spills(&state, &segment.texts));
    Ok((state, chunks))
}

fn finished_boundary(mut state: State) -> Result<State> {
    let pending = state.pending();
    let head = pending.first().ok_or(RecallError::Python("IndexError"))?;
    let line_end = pending_int(head, 1)?;
    let is_new = head.get(2).is_some_and(Value::truthy);
    if is_new {
        state.set("since_compact", int(0));
    }
    state.set("index_offset", int(line_end));
    state.set_pending(pending[1..].to_vec());
    state.set_spills(Vec::new());
    Ok(state)
}

fn run_spill_stage(
    conn: &Connection,
    session: &str,
    mut state: State,
    deadline: Instant,
) -> Result<(State, usize, bool)> {
    let (count, remaining) = index_spills(conn, session, state.spills(), &state, deadline)?;
    let unfinished = !remaining.is_empty();
    state.set_spills(remaining);
    if unfinished {
        return Ok((state, count, false));
    }
    Ok((finished_boundary(state)?, count, true))
}

struct Step {
    state: State,
    chunks: usize,
    spills: usize,
    finished: bool,
}

fn run_step(
    conn: &Connection,
    session: &str,
    transcript: &Path,
    state: State,
    deadline: Instant,
) -> Result<Step> {
    let pending = state.pending();
    let head = pending.first().ok_or(RecallError::Python("IndexError"))?;
    let line_start = pending_int(head, 0)?;
    if state.int_field("index_offset") < line_start {
        let (state, chunks) = indexed_part(conn, session, transcript, state, line_start, deadline)?;
        return Ok(Step {
            state,
            chunks,
            spills: 0,
            finished: false,
        });
    }
    let (state, spills, finished) = run_spill_stage(conn, session, state, deadline)?;
    Ok(Step {
        state,
        chunks: 0,
        spills,
        finished,
    })
}

/// What one index run did: the state it reached, counts, and the error that stopped it, if any.
struct Progress {
    state: State,
    boundaries: usize,
    chunks: usize,
    spills: usize,
    redactions: i64,
    error: Option<RecallError>,
}

impl Progress {
    fn new(state: State) -> Progress {
        Progress {
            state,
            boundaries: 0,
            chunks: 0,
            spills: 0,
            redactions: 0,
            error: None,
        }
    }

    fn any_work(&self) -> bool {
        self.boundaries > 0 || self.chunks > 0 || self.spills > 0
    }
}

fn advance(
    conn: &Connection,
    session: &str,
    transcript: &Path,
    progress: &mut Progress,
    deadline: Instant,
) -> Result<bool> {
    let before = progress.state.clone();
    let step = run_step(conn, session, transcript, before.clone(), deadline)?;
    progress.chunks += step.chunks;
    progress.spills += step.spills;
    progress.boundaries += usize::from(step.finished);
    let moved = step.state != before;
    progress.state = step.state;
    Ok(moved)
}

fn run_loop(
    conn: &Connection,
    session: &str,
    transcript: &Path,
    progress: &mut Progress,
    deadline: Instant,
) -> Result<()> {
    while progress.state.has_pending() && Instant::now() < deadline {
        if !advance(conn, session, transcript, progress, deadline)? {
            break;
        }
    }
    Ok(())
}

fn run_pending(
    conn: &Connection,
    session: &str,
    transcript: &Path,
    state: State,
    deadline: Instant,
) -> Result<Progress> {
    let mut progress = Progress::new(state);
    let before = redactions_total(conn)?;
    progress.error = run_loop(conn, session, transcript, &mut progress, deadline).err();
    progress.redactions = redactions_total(conn)? - before;
    Ok(progress)
}

fn give_up_on_head(state: &mut State) -> Result<()> {
    let pending = state.pending();
    let head = pending.first().ok_or(RecallError::Python("IndexError"))?;
    state.set("index_offset", int(pending_int(head, 1)?));
    state.set_pending(pending[1..].to_vec());
    state.set_spills(Vec::new());
    Ok(())
}

fn counted_head(head: &Pending, failures: i64) -> Pending {
    let mut counted = head[..3].to_vec();
    counted.push(int(failures));
    counted
}

fn after_failure(session: &str, mut state: State) -> Result<State> {
    let pending = state.pending();
    state.set("retry_wait", int(RETRY_AFTER_PROMPTS));
    let Some(head) = pending.first() else {
        return Ok(state);
    };
    let failures = pending_int(head, 3)? + 1;
    if failures >= MAX_ATTEMPTS {
        let detail = json!({"session_id": session, "stage": "gave_up", "failures": failures});
        log_event("recall_error", detail);
        give_up_on_head(&mut state)?;
        return Ok(state);
    }
    let mut counted = vec![counted_head(head, failures)];
    counted.extend_from_slice(&pending[1..]);
    state.set_pending(counted);
    Ok(state)
}

fn failed_state(session: &str, state: State, error: &RecallError) -> Result<State> {
    let detail = json!({"session_id": session, "stage": "index", "error": error.class_name()});
    log_event("recall_error", detail);
    after_failure(session, state)
}

fn log_progress(session: &str, progress: &Progress) {
    if !progress.any_work() {
        return;
    }
    let detail = json!({
        "session_id": session,
        "compacts": progress.boundaries,
        "chunks": progress.chunks,
        "spills": progress.spills,
        "redactions": progress.redactions,
    });
    log_event("recall_index", detail);
    prune_spill(&state_dir_path(), STATE_MAX_AGE_SECONDS);
}

fn run_in_db(
    session: &str,
    transcript: &Path,
    state: &State,
    deadline: Instant,
    tokenizer: &str,
) -> Result<Progress> {
    connected(Some(tokenizer), |conn| {
        let progress = run_pending(conn, session, transcript, state.clone(), deadline)?;
        let _ = prune_cheap(conn);
        Ok(progress)
    })
}

fn index_pending(
    session: &str,
    transcript: &Path,
    state: State,
    deadline: Instant,
    tokenizer: &str,
) -> Result<State> {
    if !state.has_pending() {
        return Ok(state);
    }
    let progress = match run_in_db(session, transcript, &state, deadline, tokenizer) {
        Ok(progress) => progress,
        Err(error) => return failed_state(session, state, &error),
    };
    log_progress(session, &progress);
    match &progress.error {
        Some(error) => failed_state(session, progress.state.clone(), error),
        None => Ok(progress.state),
    }
}

/// Index what is pending, or count down the wait after a failure.
pub fn wait_or_index(
    session: &str,
    transcript: &Path,
    mut state: State,
    deadline: Instant,
    tokenizer: &str,
) -> Result<State> {
    let waiting = state.int_field("retry_wait");
    if waiting > 0 {
        state.set("retry_wait", int(waiting - 1));
        return Ok(state);
    }
    index_pending(session, transcript, state, deadline, tokenizer)
}

/// The queued boundaries of the state plus the new ones, newest MAX_PENDING kept.
pub fn queue_boundaries(state: &State, found: &[(i64, i64)], is_new: bool) -> Vec<Pending> {
    let mut pending = state.pending();
    for (start, end) in found {
        pending.push(vec![int(*start), int(*end), Value::Bool(is_new), int(0)]);
    }
    let skip = pending.len().saturating_sub(MAX_PENDING);
    pending.split_off(skip)
}
