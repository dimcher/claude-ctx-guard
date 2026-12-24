//! Appending to the shared log files, with a size cap. The Python twin is `hooks/ctx_guard_log.py`;
//! both cut an oversized file the same way, byte for byte, and both hold an flock on
//! `<file>.lock` for every append and cut so no other hook's line is lost.
use crate::filelock;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const MAX_LOG_BYTES: u64 = 1_048_576;
pub const KEEP_LOG_BYTES: u64 = MAX_LOG_BYTES / 2;

/// The newest complete lines of `data` that fit in `keep` bytes; an unfinished last line is dropped.
pub fn newest_lines(data: &[u8], keep: usize) -> &[u8] {
    let start = start_of_first_whole_line(data, data.len().saturating_sub(keep));
    let kept = &data[start..];
    match kept.iter().rposition(|byte| *byte == b'\n') {
        Some(last) => &kept[..=last],
        None => &kept[..0],
    }
}

fn start_of_first_whole_line(data: &[u8], start: usize) -> usize {
    if start == 0 || data[start - 1] == b'\n' {
        return start;
    }
    match data[start..].iter().position(|byte| *byte == b'\n') {
        Some(offset) => start + offset + 1,
        None => data.len(),
    }
}

/// `.{name}.{pid}.tmp` beside `path`, the name `ctx_guard_log.temp_path_for` gives.
pub fn temp_path_for(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!(".{}.{}.tmp", name, std::process::id()))
}

pub fn write_replacing(path: &Path, data: &[u8]) {
    let temp = temp_path_for(path);
    let result = fs::write(&temp, data).and_then(|_| crate::replace_file(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
}

/// Cuts `path` down to its newest lines when it is over `MAX_LOG_BYTES`. Never fails the caller.
pub fn trim_if_large(path: &Path) {
    let large = fs::metadata(path)
        .map(|meta| meta.len() > MAX_LOG_BYTES)
        .unwrap_or(false);
    if !large {
        return;
    }
    if let Ok(data) = fs::read(path) {
        write_replacing(path, newest_lines(&data, KEEP_LOG_BYTES as usize));
    }
}

/// Appends `line` plus a newline to `path`, trimming the file first when it is too big.
pub fn append_line(path: &Path, line: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    filelock::locked(path, || trim_then_append(path, line))
}

fn trim_then_append(path: &Path, line: &str) -> io::Result<()> {
    trim_if_large(path);
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(format!("{}\n", line).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_newest_whole_lines_and_drops_the_cut_one() {
        assert_eq!(newest_lines(b"aaa\nbbb\nccc\n", 6), b"ccc\n");
        assert_eq!(newest_lines(b"aaa\nbbb\nccc\n", 8), b"bbb\nccc\n");
    }

    #[test]
    fn drops_an_unfinished_last_line() {
        assert_eq!(newest_lines(b"aaa\nbbb\ncc", 100), b"aaa\nbbb\n");
    }

    #[test]
    fn one_line_longer_than_the_limit_leaves_nothing() {
        assert_eq!(newest_lines(b"aaaaaaaaaa\n", 4), b"");
    }

    #[test]
    fn an_append_waits_while_another_hook_holds_the_log_lock() {
        let dir = std::env::temp_dir().join(format!("ctx-guard-lock-{}", std::process::id()));
        let path = dir.join("log.jsonl");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let holding = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let holder = {
            let (path, holding) = (path.clone(), holding.clone());
            std::thread::spawn(move || {
                filelock::locked(&path, || {
                    holding.store(true, std::sync::atomic::Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(400));
                })
            })
        };
        while !holding.load(std::sync::atomic::Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let started = std::time::Instant::now();
        append_line(&path, "waited").unwrap();
        assert!(started.elapsed() >= std::time::Duration::from_millis(300));
        holder.join().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "waited\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_after_a_trim_keeps_the_new_line() {
        let dir = std::env::temp_dir().join(format!("ctx-guard-log-{}", std::process::id()));
        let path = dir.join("log.jsonl");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let line = "x".repeat(99);
        let filler: String = (0..(MAX_LOG_BYTES / 100 + 5))
            .map(|_| format!("{}\n", line))
            .collect();
        fs::write(&path, filler).unwrap();
        append_line(&path, "newest").unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.ends_with("\nnewest\n"));
        assert!((text.len() as u64) <= KEEP_LOG_BYTES + 10);
        let _ = fs::remove_dir_all(&dir);
    }
}
