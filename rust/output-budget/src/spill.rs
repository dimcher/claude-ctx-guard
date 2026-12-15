//! The spill file that holds the full result, kept for three days.
use ctx_guard_common::oserror::{os_error_text, Call};
use ctx_guard_common::textmode::newlines;
use ctx_guard_common::{now_millis, now_secs, state_dir};
use std::fs;
use std::path::{Path, PathBuf};

use crate::text::safe_name;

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

/// Saves the full text and returns its path as text.
pub fn write(tool_name: &str, text: &str) -> Result<String, String> {
    let dir = spill_dir();
    fs::create_dir_all(&dir).map_err(|error| os_error_text(&error, &dir, Call::System))?;
    prune(&dir)?;
    let name = format!(
        "mcp-{}-{}-{}.txt",
        now_millis(),
        std::process::id(),
        safe_name(tool_name)
    );
    let path = dir.join(name);
    fs::write(&path, newlines(text).as_bytes())
        .map_err(|error| os_error_text(&error, &path, Call::Runtime))?;
    Ok(path.display().to_string())
}
