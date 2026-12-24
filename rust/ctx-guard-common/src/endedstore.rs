//! The ids of sessions known to have ended, kept in `ended-sessions.json` so they stay hidden after the process that replaced them exits.
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::Path;

pub const FILE_NAME: &str = "ended-sessions.json";
const KEEP_SECONDS: i64 = 24 * 3600;

pub type EndedIds = BTreeMap<String, i64>;

fn seen_seconds(value: &Value) -> Option<i64> {
    if value.is_boolean() {
        return None;
    }
    value
        .as_f64()
        .filter(|seconds| seconds.is_finite())
        .map(|seconds| seconds as i64)
}

fn entries_of(map: &Map<String, Value>) -> EndedIds {
    map.iter()
        .filter_map(|(id, seen)| Some((id.clone(), seen_seconds(seen)?)))
        .collect()
}

fn is_fresh(seen: i64, now: f64) -> bool {
    now - seen as f64 <= KEEP_SECONDS as f64
}

/// The saved ids seen within the last 24 hours; a missing or unreadable file gives none.
pub fn load(dir: &Path, now: f64) -> EndedIds {
    let Some(Value::Object(map)) = std::fs::read_to_string(dir.join(FILE_NAME))
        .ok()
        .and_then(|text| crate::parse_lenient(&text))
    else {
        return EndedIds::new();
    };
    let mut ids = entries_of(&map);
    ids.retain(|_, seen| is_fresh(*seen, now));
    ids
}

fn save(dir: &Path, ids: &EndedIds) {
    let _ = crate::fsutil::write_json_atomic(
        dir,
        ".ended-sessions-",
        &dir.join(FILE_NAME),
        &json!(ids),
    );
}

fn apply(ids: &mut EndedIds, add: &[String], forget: &[String], now: f64) -> bool {
    let before = ids.clone();
    for id in add {
        ids.entry(id.clone()).or_insert(now as i64);
    }
    for id in forget {
        ids.remove(id);
    }
    *ids != before
}

/// Adds `add` and drops `forget`, writing the file only when that changed something. Failures are ignored.
pub fn update(dir: &Path, add: &[String], forget: &[String], now: f64) -> EndedIds {
    let mut ids = load(dir, now);
    if apply(&mut ids, add, forget, now) {
        save(dir, &ids);
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> std::path::PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("ended-store-{}-{}", std::process::id(), n));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn added_ids_come_back_and_old_ones_are_pruned() {
        let dir = temp();
        std::fs::write(dir.join(FILE_NAME), r#"{"stale":1,"fresh":999990}"#).unwrap();
        let ids = update(&dir, &names(&["new"]), &[], 1_000_000.0);
        assert_eq!(ids.keys().cloned().collect::<Vec<_>>(), ["fresh", "new"]);
        assert_eq!(load(&dir, 1_000_000.0), ids);
    }

    #[test]
    fn forgotten_ids_leave_the_file() {
        let dir = temp();
        update(&dir, &names(&["a", "b"]), &[], 100.0);
        assert!(!update(&dir, &[], &names(&["a"]), 100.0).contains_key("a"));
    }

    #[test]
    fn a_bad_file_reads_as_empty_and_is_replaced() {
        let dir = temp();
        std::fs::write(dir.join(FILE_NAME), "{nope").unwrap();
        assert!(load(&dir, 5.0).is_empty());
        assert!(update(&dir, &names(&["a"]), &[], 5.0).contains_key("a"));
    }

    #[test]
    fn no_change_writes_nothing() {
        let dir = temp();
        update(&dir, &[], &names(&["x"]), 5.0);
        assert!(!dir.join(FILE_NAME).exists());
    }
}
