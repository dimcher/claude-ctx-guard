//! Stop hook: keeps one token snapshot per session in session-outcomes.jsonl.
//!
//! Rust port of hooks/session-snapshot (Python). It fails open and prints nothing.
mod outcomes;
mod payload;
mod record;
mod transcript;

use ctx_guard_common::crash::guard;
use ctx_guard_common::pyjson::Value;
use payload::TranscriptPath;
use std::io::{self, Read};

const HOOK: &str = "session-snapshot";

fn read_payload() -> Option<Value> {
    let mut input = Vec::new();
    io::stdin().read_to_end(&mut input).ok()?;
    payload::parse(&input)
}

fn snapshot(payload: &Value) {
    let session_id = payload
        .get("session_id")
        .cloned()
        .unwrap_or_else(|| Value::Str(String::new()));
    let path = match payload::transcript_path(payload) {
        TranscriptPath::Unusable => return,
        TranscriptPath::Missing => return record::log_result("no-transcript", &session_id, None),
        TranscriptPath::File(path) => path,
    };
    if !session_id.truthy() {
        return record::log_result("no-session-id", &session_id, None);
    }
    let tokens = transcript::context_tokens(&path);
    let Some(new_record) = record::build(payload, &session_id, tokens) else {
        return;
    };
    if outcomes::save_snapshot(&session_id, &new_record) {
        record::log_result("recorded", &session_id, Some(tokens));
    }
}

fn run() {
    if let Some(payload) = read_payload() {
        snapshot(&payload);
    }
}

fn main() {
    guard(HOOK, run);
}
