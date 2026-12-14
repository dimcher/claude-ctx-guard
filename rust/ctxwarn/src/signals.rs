//! Publishes the latest size, compaction count and growth rate for the other hooks to read.
use crate::prune::prune_stale;
use crate::pyfmt::dumps;
use crate::session::is_session_signal;
use crate::state::{growth, write_atomically, State};
use ctx_guard_common::now_secs;
use serde_json::json;
use std::fs::{self, File};
use std::io;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

const SIGNAL_MAX_AGE_SECS: f64 = 3.0 * 24.0 * 3600.0;

fn signal_text(size: i64, compactions: i64, state: &State) -> String {
    let (rate, samples) = growth(state);
    dumps(&json!({
        "ts": now_secs(),
        "tokens": size,
        "compactions": compactions,
        "growth": {"rate_per_turn": rate, "samples": samples},
    }))
}

fn lock_exclusive(lock: &File) {
    unsafe {
        libc::flock(lock.as_raw_fd(), libc::LOCK_EX);
    }
}

fn lock_path(target: &Path) -> PathBuf {
    let mut path = target.as_os_str().to_owned();
    path.push(".lock");
    PathBuf::from(path)
}

fn write_locked(target: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let lock = File::create(lock_path(target))?;
    lock_exclusive(&lock);
    write_atomically(target, text)
}

pub fn write_signals(dir: &Path, key: &str, size: i64, compactions: i64, state: &State) {
    let text = signal_text(size, compactions, state);
    let sessions = dir.join("sessions");
    let _ = write_locked(&dir.join("ctxwarn.json"), &text);
    let _ = write_locked(&sessions.join(format!("{key}.json")), &text);
    prune_stale(&sessions, SIGNAL_MAX_AGE_SECS, is_session_signal);
}
