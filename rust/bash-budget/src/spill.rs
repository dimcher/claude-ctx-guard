//! The spill file that holds the full output, kept for three days.
use ctx_guard_common::hookenv::{prune_spill, spill_dir, SPILL_KEEP_SECONDS};
use ctx_guard_common::now_millis;
use std::fs;
use std::io;
use std::path::Path;

use crate::payload::{stream_text, STREAMS};
use ctx_guard_common::pyjson::Value;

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
    prune_spill(&dir, SPILL_KEEP_SECONDS);
    let path = dir.join(format!("bash-{}-{}.txt", now_millis(), std::process::id()));
    fs::write(&path, spill_body(response)).map_err(|error| os_error_text(&error, &path))?;
    Ok(path.display().to_string())
}
