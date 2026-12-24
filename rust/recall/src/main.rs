//! UserPromptSubmit hook: bring back excerpts of what a compact dropped.
//!
//! Rust port of hooks/recall (Python). It reads and writes the same `recall.db`, `recall-state/`
//! files and log rows, so a user can switch between the two without indexing again. It ranks by
//! keyword only: with `recall_vectors` on it logs `recall_vectors_unavailable` once and ignores
//! the vector rows. Fails open: any problem ends with no output and exit 0.
mod files;
mod index;
mod lookup;
mod scan;
mod settings;
mod state;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;

use ctx_guard_common::crash::guard;
use ctx_guard_common::hookenv::context_guard_off;
use ctx_guard_common::pyjson::{self, Value};
use recall_core::db::{connected, forget_session, prune, usable_tokenizer};
use recall_core::error::Result;
use serde_json::json;
use settings::{deadline_from, Config};
use state::{
    int, is_current_redact_version, load_state, redact_version_value, save_state, state_file, State,
};

const HOOK: &str = "recall";
pub const RETRY_AFTER_PROMPTS: i64 = 5;
const NO_FTS5_STAMP: &str = "recall-no-fts5";
const NO_TRIGRAM_STAMP: &str = "recall-no-trigram";
const NO_VECTORS_STAMP: &str = "recall-no-vectors";
const PRUNE_STAMP: &str = "recall-pruned";
const VECTORS_UNAVAILABLE_REASON: &str = "compiled hook";

pub struct Event {
    pub session_id: String,
    pub transcript: PathBuf,
    pub prompt: Option<String>,
}

pub fn log_event(kind: &str, detail: serde_json::Value) {
    ctx_guard_common::log_event(HOOK, kind, detail);
}

fn non_empty_text(event: &Value, key: &str) -> Option<String> {
    match event.get(key) {
        Some(Value::Str(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

fn read_event() -> Option<Event> {
    let mut bytes = Vec::new();
    std::io::stdin().read_to_end(&mut bytes).ok()?;
    let parsed = pyjson::parse(&String::from_utf8(bytes).ok()?).ok()?;
    if !matches!(parsed, Value::Dict(_)) {
        return None;
    }
    let prompt = match parsed.get("prompt") {
        Some(Value::Str(text)) => Some(text.clone()),
        _ => None,
    };
    Some(Event {
        session_id: non_empty_text(&parsed, "session_id")?,
        transcript: PathBuf::from(non_empty_text(&parsed, "transcript_path")?),
        prompt,
    })
}

fn fresh_state(transcript: &Path) -> Result<State> {
    let start = scan::first_run_start(transcript)?;
    let identity = scan::transcript_identity(transcript)?;
    Ok(State(vec![
        ("scan_offset".into(), int(start)),
        ("index_offset".into(), int(start)),
        ("since_compact".into(), Value::Null),
        ("initial_scan".into(), Value::Bool(true)),
        ("pending".into(), Value::List(Vec::new())),
        ("retry_wait".into(), int(0)),
        ("identity".into(), identity_value(&identity)),
        ("redact_version".into(), redact_version_value()),
    ]))
}

fn identity_value(identity: &scan::Identity) -> Value {
    Value::Dict(vec![
        ("inode".into(), Value::Int(identity.inode.to_string())),
        ("head".into(), Value::Str(identity.head.clone())),
    ])
}

fn identity_changed(state: &State, transcript: &Path) -> Result<bool> {
    let shrunk = || -> Result<bool> {
        Ok(scan::transcript_size(transcript)? < state.int_field("scan_offset"))
    };
    let Some(saved) = state
        .get("identity")
        .filter(|v| matches!(v, Value::Dict(_)))
    else {
        return shrunk();
    };
    let now = scan::transcript_identity(transcript)?;
    if !matches!(saved.get("inode"), Some(Value::Int(digits)) if *digits == now.inode.to_string()) {
        return Ok(true);
    }
    let head_changed = match saved.get("head") {
        Some(head) if head.truthy() => *head != Value::Str(now.head.clone()),
        _ => false,
    };
    if head_changed {
        return Ok(true);
    }
    shrunk()
}

fn adopt_identity(mut state: State, transcript: &Path) -> Result<State> {
    let has_head = state
        .get("identity")
        .and_then(|saved| saved.get("head"))
        .is_some_and(Value::truthy);
    if !has_head {
        state.set(
            "identity",
            identity_value(&scan::transcript_identity(transcript)?),
        );
    }
    Ok(state)
}

fn forget_quietly(session: &str) {
    let _ = connected(None, |conn| forget_session(conn, session));
}

fn usable_state(saved: Option<State>, session: &str, transcript: &Path) -> Result<State> {
    let Some(state) = saved else {
        return fresh_state(transcript);
    };
    if !is_current_redact_version(state.get("redact_version"))
        || identity_changed(&state, transcript)?
    {
        forget_quietly(session);
        return fresh_state(transcript);
    }
    adopt_identity(state, transcript)
}

fn project_of(transcript: &Path) -> String {
    let absolute = recall_core::paths::absolute(transcript);
    absolute
        .parent()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn scan_for_compacts(mut state: State, transcript: &Path, deadline: Instant) -> Result<State> {
    let scanned = scan::find_boundaries(transcript, state.int_field("scan_offset"), deadline)?;
    let initial = state.get("initial_scan").cloned();
    let is_new = !initial.as_ref().is_some_and(Value::truthy);
    let pending = index::queue_boundaries(&state, &scanned.found, is_new);
    state.set("scan_offset", int(scanned.reached));
    state.set_pending(pending);
    let still_initial = match initial {
        Some(value) if value.truthy() => Value::Bool(!scanned.complete),
        Some(value) => value,
        None => Value::Bool(false),
    };
    state.set("initial_scan", still_initial);
    Ok(state)
}

fn tokenizer_for(config: &Config) -> Result<&'static str> {
    let usable = usable_tokenizer(Some(&config.tokenizer));
    let stamp = files::stamp_path(NO_TRIGRAM_STAMP);
    if usable == config.tokenizer {
        files::clear_stamp(&stamp)?;
    } else if !stamp.exists() {
        files::touch_stamp(&stamp)?;
        log_event(
            "recall_unavailable",
            json!({"reason": "sqlite has no trigram tokenizer"}),
        );
    }
    Ok(usable)
}

fn vectors_unavailable() -> Result<()> {
    let stamp = files::stamp_path(NO_VECTORS_STAMP);
    if !stamp.exists() {
        files::touch_stamp(&stamp)?;
        log_event(
            "recall_vectors_unavailable",
            json!({"reason": VECTORS_UNAVAILABLE_REASON}),
        );
    }
    Ok(())
}

fn note_vectors_unavailable(config: &Config, needed: bool, deadline: Instant) -> Result<()> {
    if config.vectors && needed && Instant::now() < deadline {
        return vectors_unavailable();
    }
    Ok(())
}

fn prune_daily() -> Result<()> {
    let stamp = files::stamp_path(PRUNE_STAMP);
    if !files::stamp_is_due(&stamp) {
        return Ok(());
    }
    let _ = connected(None, prune);
    files::touch_stamp(&stamp)
}

fn recall_for_prompt(event: &Event, config: &Config, start: Instant) -> Result<Option<String>> {
    let deadline = deadline_from(start);
    let path = state_file(&event.session_id);
    let saved = load_state(&path);
    let mut state = usable_state(saved, &event.session_id, &event.transcript)?;
    state.set("project", Value::Str(project_of(&event.transcript)));
    state = scan_for_compacts(state, &event.transcript, deadline)?;
    let had_pending = state.has_pending();
    let tokenizer = tokenizer_for(config)?;
    state = index::wait_or_index(
        &event.session_id,
        &event.transcript,
        state,
        deadline,
        tokenizer,
    )?;
    let needed = had_pending || lookup::window_is_open(&state, config);
    note_vectors_unavailable(config, needed, deadline)?;
    let (text, state) = lookup::lookup_in_window(event, state, config);
    save_state(&path, &state)?;
    prune_daily()?;
    Ok(text)
}

fn run(start: Instant) -> Result<Option<String>> {
    let config = Config::load();
    if !config.enabled {
        return Ok(None);
    }
    files::clear_stamp(&files::stamp_path(NO_FTS5_STAMP))?;
    let Some(event) = read_event() else {
        return Ok(None);
    };
    recall_for_prompt(&event, &config, start)
}

fn respond(text: &str) {
    let output = json!({"hookSpecificOutput": {"hookEventName": "UserPromptSubmit", "additionalContext": text}});
    println!("{}", ctx_guard_common::pyjson::py_dumps(&output));
}

fn run_hook() {
    let start = Instant::now();
    if context_guard_off() {
        return;
    }
    if let Ok(Some(text)) = run(start) {
        respond(&text);
    }
}

fn main() {
    guard(HOOK, run_hook);
}
