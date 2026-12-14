//! An exclusive `flock` on `<file>.lock`, the same lock the Python hooks take in `ctx_guard_log.locked`.
//! Fail-open: when the lock cannot be opened or taken, the work runs without it.
use std::fs::{File, OpenOptions};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

pub fn lock_path_for(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    PathBuf::from(name)
}

fn open_lock(path: &Path) -> Option<File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok()?;
    }
    let handle = OpenOptions::new()
        .create(true)
        .append(true)
        .open(lock_path_for(path))
        .ok()?;
    unsafe {
        libc::flock(handle.as_raw_fd(), libc::LOCK_EX);
    }
    Some(handle)
}

/// Runs `body` while holding the lock for `path`, then releases it.
pub fn locked<T>(path: &Path, body: impl FnOnce() -> T) -> T {
    let handle = open_lock(path);
    let result = body();
    drop(handle);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lock_file_sits_next_to_the_data_file() {
        assert_eq!(
            lock_path_for(Path::new("/a/b/log.jsonl")),
            PathBuf::from("/a/b/log.jsonl.lock")
        );
    }

    #[test]
    fn a_missing_folder_does_not_stop_the_work() {
        assert_eq!(locked(Path::new("/no/such/folder/x.json"), || 7), 7);
    }
}
