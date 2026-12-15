//! The spill file that holds the full output, kept for three days.
use ctx_guard_common::oserror::{os_error_text, Call};
use ctx_guard_common::textmode::newlines;
use ctx_guard_common::{now_millis, now_secs, state_dir};
use std::fs;
use std::path::{Path, PathBuf};

use crate::payload::{stream_text, STREAMS};
use ctx_guard_common::pyjson::Value;

const SPILL_KEEP_SECONDS: f64 = 3.0 * 24.0 * 3600.0;

fn spill_dir() -> PathBuf {
    state_dir().join("spill")
}

fn is_expired(path: &Path, cutoff: f64) -> bool {
    let modified = fs::metadata(path).and_then(|meta| meta.modified()).ok();
    let seconds = modified
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|age| age.as_secs_f64());
    seconds.is_some_and(|at| at < cutoff)
}

fn prune(dir: &Path) -> Result<(), String> {
    let cutoff = now_secs() - SPILL_KEEP_SECONDS;
    let entries = fs::read_dir(dir).map_err(|error| os_error_text(&error, dir, Call::System))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if is_expired(&path, cutoff) {
            let _ = fs::remove_file(&path);
        }
    }
    Ok(())
}

fn spill_body(response: &Value) -> String {
    STREAMS
        .iter()
        .map(|name| (name, stream_text(response, name)))
        .filter(|(_, text)| !text.is_empty())
        .map(|(name, text)| format!("===== {} =====\n{}\n", name, text))
        .collect()
}

/// Saves every non-empty stream and returns the file path as text.
pub fn write(response: &Value) -> Result<String, String> {
    let dir = spill_dir();
    fs::create_dir_all(&dir).map_err(|error| os_error_text(&error, &dir, Call::System))?;
    prune(&dir)?;
    let path = dir.join(format!("bash-{}-{}.txt", now_millis(), std::process::id()));
    fs::write(&path, newlines(&spill_body(response)).as_bytes())
        .map_err(|error| os_error_text(&error, &path, Call::Runtime))?;
    Ok(path.display().to_string())
}
