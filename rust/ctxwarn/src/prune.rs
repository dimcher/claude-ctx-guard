//! Removes old files of ours from a state folder, at most once a day.
use std::fs;
use std::path::Path;
use std::time::SystemTime;

const INTERVAL_SECS: f64 = 24.0 * 3600.0;
const STAMP: &str = ".prune-stamp.json";

fn age_secs(path: &Path, now: SystemTime) -> Option<f64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    Some(match now.duration_since(modified) {
        Ok(age) => age.as_secs_f64(),
        Err(early) => -early.duration().as_secs_f64(),
    })
}

fn is_due(stamp: &Path, now: SystemTime) -> bool {
    age_secs(stamp, now).is_none_or(|age| age >= INTERVAL_SECS)
}

fn remove_if_older(path: &Path, max_age_secs: f64, now: SystemTime) {
    if age_secs(path, now).is_some_and(|age| age > max_age_secs) {
        let _ = fs::remove_file(path);
    }
}

pub fn prune_stale(dir: &Path, max_age_secs: f64, is_ours: fn(&str) -> bool) {
    let stamp = dir.join(STAMP);
    let now = SystemTime::now();
    if !is_due(&stamp, now) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if is_ours(&entry.file_name().to_string_lossy()) {
            remove_if_older(&entry.path(), max_age_secs, now);
        }
    }
    let _ = fs::write(stamp, "{}");
}
