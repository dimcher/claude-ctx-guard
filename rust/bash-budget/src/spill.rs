//! The spill file that holds the full output, kept for three days.
use ctx_guard_common::{now_millis, now_secs, state_dir};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::payload::{stream_text, STREAMS};
use ctx_guard_common::pyjson::Value;

const SPILL_KEEP_SECONDS: f64 = 3.0 * 24.0 * 3600.0;

fn spill_dir() -> PathBuf {
    state_dir().join("spill")
}

/// Formats an I/O error the way Python's `str(OSError)` does, so the logged text matches.
fn os_error_text(error: &io::Error, path: &Path) -> String {
    let Some(code) = error.raw_os_error() else {
        return error.to_string();
    };
    let full = error.to_string();
    let message = full
        .strip_suffix(&format!(" (os error {})", code))
        .unwrap_or(&full);
    format!("[Errno {}] {}: '{}'", code, message, path.display())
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
    let entries = fs::read_dir(dir).map_err(|error| os_error_text(&error, dir))?;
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
    fs::create_dir_all(&dir).map_err(|error| os_error_text(&error, &dir))?;
    prune(&dir)?;
    let path = dir.join(format!("bash-{}-{}.txt", now_millis(), std::process::id()));
    fs::write(&path, spill_body(response)).map_err(|error| os_error_text(&error, &path))?;
    Ok(path.display().to_string())
}
