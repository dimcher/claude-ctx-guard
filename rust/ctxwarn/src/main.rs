//! UserPromptSubmit hook: warns when the session context is large or has compacted often.
//!
//! Rust port of hooks/ctxwarn (Python). It scans only the new transcript bytes, keeps per-transcript
//! state under `~/.claude/scripts/hooks/.ctxwarn-state`, publishes signals for the other hooks and
//! prints a `systemMessage` when a warning is due. Fails open: any problem ends with no output.
mod prune;
mod pyfmt;
mod scan;
mod session;
mod settings;
mod signals;
mod state;
mod warn;

use ctx_guard_common::crash::guard;
use ctx_guard_common::read_stdin_json;
use serde_json::{json, Value};
use session::{is_state_file, session_key};
use settings::{Budget, Settings};
use state::{load_state, state_file};
use warn::Context;

const HOOK: &str = "ctxwarn";
const STATE_MAX_AGE_SECS: f64 = 14.0 * 24.0 * 3600.0;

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

fn collect_warnings(settings: &Settings, transcript: &str, key: &str) -> Option<Vec<String>> {
    let budget = Budget::start(settings.budget_ms);
    if budget.exhausted() {
        return None;
    }
    let scan = scan::scan_incremental(&settings.state_dir, transcript, &budget).ok()?;
    let state_path = state_file(&settings.state_dir, transcript);
    let state = load_state(&state_path);
    signals::write_signals(
        &settings.signals_dir(),
        key,
        scan.size,
        scan.compactions,
        &state,
    );
    prune::prune_stale(&settings.state_dir, STATE_MAX_AGE_SECS, is_state_file);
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
        let message = pyfmt::dumps(&json!({"systemMessage": found.join(" ")}));
        ctx_guard_common::textmode::print_line(&message);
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
    let key = session_key(&event, &transcript);
    if let Some(found) = collect_warnings(&settings, &transcript, &key) {
        print_warnings(&found);
    }
}
