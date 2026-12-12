//! UserPromptSubmit hook: warns when the session context is large or has compacted often.
//!
//! Rust port of hooks/ctxwarn (Python). It scans only the new transcript bytes, keeps per-transcript
//! state under `~/.claude/scripts/hooks/.ctxwarn-state`, publishes signals for the other hooks and
//! prints a `systemMessage` when a warning is due. Fails open: any problem ends with no output.
mod md5;
mod pyfmt;
mod scan;
mod settings;
mod signals;
mod state;
mod warn;

use ctx_guard_common::crash::guard;
use ctx_guard_common::read_stdin_json;
use serde_json::{json, Value};
use settings::{Budget, Settings};
use state::{load_state, state_file};
use warn::Context;

const HOOK: &str = "ctxwarn";

fn transcript_path(event: &Value) -> Option<String> {
    let object = event.as_object()?;
    Some(
        object
            .get("transcript_path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    )
}

fn collect_warnings(settings: &Settings, transcript: &str) -> Option<Vec<String>> {
    let budget = Budget::start(settings.budget_ms);
    if budget.exhausted() {
        return None;
    }
    let scan = scan::scan_incremental(&settings.state_dir, transcript, &budget).ok()?;
    let state_path = state_file(&settings.state_dir, transcript);
    let state = load_state(&state_path);
    signals::write_signals(&settings.signals_dir(), scan.size, scan.compactions, &state);
    let ctx = Context {
        settings,
        state_path: &state_path,
        size: scan.size,
        compactions: scan.compactions,
    };
    let found = if settings.smart_warnings {
        warn::adaptive_warnings(&ctx, &state)
    } else {
        warn::legacy_warnings(&ctx)
    };
    found.ok()
}

fn print_warnings(found: &[String]) {
    if !found.is_empty() {
        println!(
            "{}",
            pyfmt::dumps(&json!({"systemMessage": found.join(" ")}))
        );
    }
}

fn main() {
    guard(HOOK, run_hook);
}

fn run_hook() {
    let Some(event) = read_stdin_json() else {
        return;
    };
    let Some(transcript) = transcript_path(&event) else {
        return;
    };
    let settings = Settings::from_env();
    if let Some(found) = collect_warnings(&settings, &transcript) {
        print_warnings(&found);
    }
}
