//! The spill file that holds the full result, kept for three days.
use ctx_guard_common::hookenv::{prune_spill, spill_dir, SPILL_KEEP_SECONDS};
use ctx_guard_common::now_millis;
use std::fs;
use std::io;
use std::path::Path;

use crate::text::safe_name;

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

/// Saves the full text and returns its path as text.
pub fn write(tool_name: &str, text: &str) -> Result<String, String> {
    let dir = spill_dir();
    fs::create_dir_all(&dir).map_err(|error| os_error_text(&error, &dir))?;
    prune_spill(&dir, SPILL_KEEP_SECONDS);
    let name = format!(
        "mcp-{}-{}-{}.txt",
        now_millis(),
        std::process::id(),
        safe_name(tool_name)
    );
    let path = dir.join(name);
    fs::write(&path, text).map_err(|error| os_error_text(&error, &path))?;
    Ok(path.display().to_string())
}
