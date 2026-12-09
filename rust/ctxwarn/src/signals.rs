//! Publishes the latest size, compaction count and growth rate for the other hooks to read.
use crate::pyfmt::dumps;
use crate::state::{growth, write_atomically, State};
use ctx_guard_common::now_secs;
use serde_json::json;
use std::fs::{self, File};
use std::io;
use std::os::unix::io::AsRawFd;
use std::path::Path;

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

fn write_locked(dir: &Path, text: &str) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let target = dir.join("ctxwarn.json");
    let lock = File::create(dir.join("ctxwarn.json.lock"))?;
    lock_exclusive(&lock);
    write_atomically(&target, text)
}

pub fn write_signals(dir: &Path, size: i64, compactions: i64, state: &State) {
    let _ = write_locked(dir, &signal_text(size, compactions, state));
}
