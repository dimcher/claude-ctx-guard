//! An exclusive lock on `<file>.lock`, the same lock the Python hooks take in `ctx_guard_log.locked`:
//! `flock` on macOS and Linux, a lock retried for a few seconds on Windows.
//! Fail-open: when the lock cannot be opened or taken, the work runs without it.
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::time::{Duration, Instant};

pub fn lock_path_for(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    PathBuf::from(name)
}

/// Write access, not append: Windows refuses a lock on an append-only handle, and the work
/// would then run unlocked.
fn open_lock(path: &Path) -> Option<File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok()?;
    }
    let handle = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_path_for(path))
        .ok()?;
    lock_exclusive(&handle);
    Some(handle)
}

/// Takes the lock on an open handle and says whether it is held.
/// On macOS and Linux this is a blocking `flock`, so it reports true.
#[cfg(unix)]
pub fn lock_exclusive(handle: &File) -> bool {
    use std::os::unix::io::AsRawFd;
    unsafe {
        libc::flock(handle.as_raw_fd(), libc::LOCK_EX);
    }
    true
}

#[cfg(windows)]
const WINDOWS_LOCK_WAIT: Duration = Duration::from_secs(3);

#[cfg(windows)]
const WINDOWS_LOCK_RETRY: Duration = Duration::from_millis(50);

/// Like `lock_first_byte_windows` in Python: retried while another process holds it, for a few
/// seconds at most. False when it was not taken.
#[cfg(windows)]
pub fn lock_exclusive(handle: &File) -> bool {
    let deadline = Instant::now() + WINDOWS_LOCK_WAIT;
    loop {
        match handle.try_lock() {
            Ok(()) => return true,
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(WINDOWS_LOCK_RETRY)
            }
            Err(_) => return false,
        }
    }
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
