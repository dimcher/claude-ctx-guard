use crate::hooks::{compiled_tool, installed_hook};
use crate::python::preferred_python;
use crate::run::{run_captured, spawn_crash_line, spawn_error_text, CaptureError, Input};
use ctx_guard_common::pyint::py_strip;
use ctx_guard_common::pyout::{crash, exit, say, warn};
use std::io::ErrorKind;
use std::time::Duration;

const COMPACT_SCRIPT: &str =
    "tell application \"iTerm2\" to tell current window to tell current session to write text \"/compact\"";

/// `cmd_compact`: types `/compact` into the active iTerm2 session through osascript.
pub fn compact() {
    let argv = ["osascript", "-e", COMPACT_SCRIPT].map(String::from);
    match run_captured(&argv, Input::Inherit, Duration::from_secs(5)) {
        Ok(_) => say("⚡ Sent /compact to iTerm2"),
        Err(CaptureError::Spawn(error)) if error.kind() == ErrorKind::NotFound => {
            say("Error: osascript not found (macOS only)");
            exit(1)
        }
        Err(CaptureError::Timeout) => say("Warning: osascript timed out — is iTerm2 running?"),
        Err(CaptureError::Spawn(error)) => {
            say(&format!(
                "Error sending /compact: {}",
                spawn_error_text(&error, "osascript")
            ));
            say("Type `/compact` manually to trigger compaction.");
        }
    }
}

const SESSION_FLAG: &str = "--compact-session";

fn session_python() -> String {
    preferred_python().unwrap_or_else(|| {
        warn("Error: compact-session needs Python 3 to run the idle-compact hook, and python3 was not found.");
        exit(1)
    })
}

fn python_argv(session_id: &str, cli_file: &str) -> Vec<String> {
    let Some(hook) = installed_hook("idle-compact", cli_file) else {
        warn("Error: hook 'idle-compact' not found.");
        exit(1)
    };
    vec![
        session_python(),
        hook,
        SESSION_FLAG.into(),
        session_id.into(),
    ]
}

fn session_argv(session_id: &str, cli_file: &str) -> Vec<String> {
    if cfg!(windows) {
        warn("Error: compact-session is macOS only (it types into iTerm2).");
        exit(1)
    }
    match compiled_tool("idle-compact") {
        Some(binary) => vec![binary, SESSION_FLAG.into(), session_id.into()],
        None => python_argv(session_id, cli_file),
    }
}

/// `cmd_compact_session`: asks idle-compact to compact one session, then prints its reply.
pub fn compact_session(session_id: &str, cli_file: &str) -> ! {
    let argv = session_argv(session_id, cli_file);
    let done = match run_captured(&argv, Input::Null, Duration::from_secs(30)) {
        Ok(done) => done,
        Err(CaptureError::Timeout) => {
            say("iTerm2 did not answer in time");
            exit(1)
        }
        Err(CaptureError::Spawn(error)) => crash(&spawn_crash_line(&error, &argv[0])),
    };
    let reply = py_strip(&done.stdout);
    if reply.is_empty() {
        say("The installed idle-compact hook is too old for this. Update ctx-guard.");
        exit(1)
    }
    say(reply);
    exit(done.status)
}
