//! Types /compact into the iTerm2 tab running this session after it has been idle for a while with a big context.
//!
//! Rust port of hooks/idle-compact (Python). Two modes:
//! - hook (default): reads the Notification JSON on stdin, decides, and for a session that needs it claims the
//!   idle period and starts this same binary as a detached `--worker`.
//! - `--worker <session> <transcript> <mtime> <tty> [outcome-json] [offset]`: waits out the idle period and
//!   types `/compact` once if the transcript stayed quiet and the screen is safe.
//!
//! `--compact-session <session>`: the tray's Compact button; compacts that one session now and prints a reply.
//!
//! IDLE_COMPACT=off disables the first two. IDLE_COMPACT=shadow runs everything except the typing and logs would-send.
//! After a send the worker watches the transcript for a compact boundary (IDLE_COMPACT_CONFIRM_SECONDS, default 180);
//! three misses in a row pause the hook for 24 hours. Fails open: any error is logged and the exit code stays 0.
mod bundle;
mod decide;
mod ended;
mod log;
mod lost;
mod outcome;
mod panel;
mod payload;
mod pyfmt;
mod rules;
mod screen;
mod settings;
mod state;
mod transcript;
mod tty;
mod watch;
mod worker;

use ctx_guard_common::crash::guard;
use pyfmt::R;
use serde_json::json;
use std::env;

const WORKER_FLAG: &str = "--worker";
const COMPACT_SESSION_FLAG: &str = "--compact-session";
const WORKER_ARGS_END: usize = 8;

fn cli_args() -> Vec<String> {
    env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

fn dispatch(args: &[String]) -> R<()> {
    if args.first().map(String::as_str) == Some(WORKER_FLAG) {
        let end = args.len().min(WORKER_ARGS_END);
        return worker::run_worker(&args[1..end]);
    }
    let payload = payload::read_payload()?;
    decide::run(&payload)
}

fn main() {
    let args = cli_args();
    if args.first().map(String::as_str) == Some(COMPACT_SESSION_FLAG) {
        std::process::exit(panel::run_compact_session(&args[1..args.len().min(2)]));
    }
    guard(log::HOOK, run_hook);
}

fn run_hook() {
    if env::var("IDLE_COMPACT").is_ok_and(|value| value == "off") {
        return;
    }
    if let Err(error) = dispatch(&cli_args()) {
        log::log(json!({"result": "error", "error": error}));
    }
}
