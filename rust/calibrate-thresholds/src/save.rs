use crate::calibrate::Calibrated;
use ctx_guard_common::logfile::append_line;
use ctx_guard_common::now_secs;
use ctx_guard_common::pyjson::{dumps, indented_chunks, Value};
use ctx_guard_common::pynum::Crash;
use ctx_guard_common::surrogates::restore_surrogates;
use std::fs;
use std::path::{Path, PathBuf};

/// How many containers deep Python's `json.dumps` goes before it raises `RecursionError`.
const MAX_DUMP_DEPTH: usize = 9998;

pub fn entry_value(entry: &Calibrated) -> Value {
    Value::Dict(vec![
        (
            "compact_threshold".into(),
            Value::Int(entry.compact_threshold.to_string()),
        ),
        ("ceiling".into(), Value::Int(entry.ceiling.to_string())),
        (
            "median_tokens".into(),
            Value::Int(entry.median_tokens.to_string()),
        ),
        ("median_regret".into(), entry.median_regret.clone()),
        (
            "session_count".into(),
            Value::Int(entry.session_count.to_string()),
        ),
        ("calibrated_at".into(), Value::Float(entry.calibrated_at)),
    ])
}

fn calibrated_value(calibrated: &[Calibrated]) -> Value {
    Value::Dict(
        calibrated
            .iter()
            .map(|entry| (entry.key.text.clone(), entry_value(entry)))
            .collect(),
    )
}

/// `json.dumps(calibrated, indent=2)`.
pub fn calibrated_json(calibrated: &[Calibrated]) -> String {
    let chunks = indented_chunks(&calibrated_value(calibrated), "  ", true, MAX_DUMP_DEPTH);
    restore_surrogates(&chunks.pieces.concat())
}

/// Text written in text mode: Windows Python writes each `\n` as `\r\n`.
fn text_mode(text: &str) -> String {
    if cfg!(windows) {
        text.replace('\n', "\r\n")
    } else {
        text.to_string()
    }
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".tmp");
    PathBuf::from(name)
}

/// Writes `path + ".tmp"` and moves it into place. A failure raises and leaves the temp file.
pub fn write_calibrated(path: &Path, calibrated: &[Calibrated]) -> Result<(), Crash> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|_| Crash)?;
    }
    let tmp = tmp_path(path);
    fs::write(&tmp, text_mode(&calibrated_json(calibrated))).map_err(|_| Crash)?;
    fs::rename(&tmp, path).map_err(|_| Crash)
}

fn depth(value: &Value) -> usize {
    match value {
        Value::List(items) => 1 + items.iter().map(depth).max().unwrap_or(0),
        Value::Dict(pairs) => 1 + pairs.iter().map(|(_, v)| depth(v)).max().unwrap_or(0),
        _ => 0,
    }
}

fn log_line(changes: Vec<(String, Value)>) -> Result<String, Crash> {
    let record = Value::Dict(vec![
        ("ts".into(), Value::Float(now_secs())),
        ("hook".into(), Value::Str("calibrate-thresholds".into())),
        ("event".into(), Value::Str("calibrated".into())),
        ("changes".into(), Value::Dict(changes)),
    ]);
    if depth(&record) > MAX_DUMP_DEPTH {
        return Err(Crash);
    }
    Ok(restore_surrogates(&dumps(&record, true)))
}

/// One `calibrated` log line with the moved values; an `OSError` on the append is ignored.
pub fn log_changes(path: &Path, changes: Vec<(String, Value)>) -> Result<(), Crash> {
    if changes.is_empty() {
        return Ok(());
    }
    let line = log_line(changes)?;
    let _ = append_line(path, &line);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_counts_nested_containers() {
        assert_eq!(depth(&Value::Int("1".into())), 0);
        let nested = Value::Dict(vec![("a".into(), Value::List(vec![Value::List(vec![])]))]);
        assert_eq!(depth(&nested), 3);
    }

    #[test]
    fn a_log_line_too_deep_for_json_dumps_raises() {
        let worker = std::thread::Builder::new().stack_size(64 << 20).spawn(|| {
            let mut deep = Value::List(vec![]);
            for _ in 0..9995 {
                deep = Value::List(vec![deep]);
            }
            let changes = vec![(
                "/p".to_string(),
                Value::Dict(vec![("ceiling".into(), deep)]),
            )];
            log_line(changes).is_err()
        });
        assert!(worker.unwrap().join().unwrap());
    }
}
