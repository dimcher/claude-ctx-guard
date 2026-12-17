use crate::num::Num;
use crate::values::{count, dict, is_str};
use ctx_guard_common::pyjson::Value;
use std::collections::HashSet;

const CHARS_PER_TOKEN: u64 = 4;
const MAX_COUNT: u64 = 1_000_000_000;

/// Totals from the recall hook's index, inject, miss and error rows.
#[derive(Default)]
pub struct Recall {
    index_runs: u64,
    chunks: u64,
    injections: u64,
    misses: u64,
    errors: u64,
    chars: u64,
    sessions: HashSet<String>,
}

/// A logged count: a plain non-negative int within range, else 0.
fn logged_count(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Int(digits)) => digits
            .parse::<u64>()
            .ok()
            .filter(|n| *n <= MAX_COUNT)
            .unwrap_or(0),
        _ => 0,
    }
}

fn event_of(entry: &Value) -> Option<&str> {
    match (entry.get("hook"), entry.get("event")) {
        (Some(hook), Some(Value::Str(event))) if is_str(hook, "recall") => Some(event),
        _ => None,
    }
}

fn session_of(entry: &Value) -> Option<&str> {
    match entry.get("session_id") {
        Some(Value::Str(id)) if !id.is_empty() => Some(id),
        _ => None,
    }
}

impl Recall {
    pub fn note(&mut self, entry: &Value) {
        match event_of(entry) {
            Some("recall_index") => self.note_index(entry),
            Some("recall_inject") => self.note_inject(entry),
            Some("recall_miss") => self.misses += 1,
            Some("recall_error") => self.errors += 1,
            _ => {}
        }
    }

    fn note_index(&mut self, entry: &Value) {
        self.index_runs += 1;
        self.chunks += logged_count(entry.get("chunks"));
    }

    fn note_inject(&mut self, entry: &Value) {
        self.injections += 1;
        self.chars += logged_count(entry.get("chars"));
        if let Some(id) = session_of(entry) {
            self.sessions.insert(id.to_string());
        }
    }

    fn hit_rate(&self) -> Value {
        let attempts = self.injections + self.misses;
        if attempts == 0 {
            return Value::Null;
        }
        let rate = self.injections as f64 / attempts as f64 * 100.0;
        Num::Float(rate).round_tenths().to_value()
    }

    pub fn to_value(&self) -> Value {
        let tokens = (self.chars + CHARS_PER_TOKEN / 2) / CHARS_PER_TOKEN;
        dict(vec![
            ("index_runs", count(self.index_runs as usize)),
            ("chunks_indexed", count(self.chunks as usize)),
            ("injections", count(self.injections as usize)),
            ("misses", count(self.misses as usize)),
            ("errors", count(self.errors as usize)),
            ("hit_rate", self.hit_rate()),
            ("chars_injected", count(self.chars as usize)),
            ("est_tokens_injected", count(tokens as usize)),
            ("sessions_with_recall", count(self.sessions.len())),
        ])
    }
}
