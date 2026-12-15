//! UserPromptSubmit hook: shows the app status when the user types `/ctx-status`.
//!
//! Rust port of hooks/ctx-status (Python). Where the Python hook would raise, this prints nothing,
//! as Python prints nothing then too. Lone surrogates in JSON text are read as U+FFFD.
mod event;
mod health;
mod outcomes;
mod pynum;
mod pystr;
mod report;
mod signals;
mod textfile;
mod version;

use ctx_guard_common::crash::guard;
use ctx_guard_common::now_secs;
use ctx_guard_common::pyjson::quote;
use ctx_guard_common::textmode::newlines;
use std::io::{self, Read, Write};

const HOOK: &str = "ctx-status";

fn status_message(input: &[u8]) -> Option<String> {
    let request = event::parse_request(input)?;
    let inputs = report::gather(request.key.as_deref(), request.verbose, now_secs()).ok()?;
    report::status_text(&inputs).ok()
}

fn run() {
    let mut input = Vec::new();
    if io::stdin().read_to_end(&mut input).is_err() {
        return;
    }
    if let Some(message) = status_message(&input) {
        let line = format!("{{\"systemMessage\": {}}}\n", quote(&message, true));
        let _ = io::stdout().write_all(newlines(&line).as_bytes());
    }
}

fn main() {
    guard(HOOK, run);
}
