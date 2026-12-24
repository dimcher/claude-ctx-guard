use crate::values::{count, dict, text};
use ctx_guard_common::pyjson::Value;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const UNKNOWN_VERSION: &str = "unknown";
/// The characters stripped from both ends of the version line, as in `server.py`.
const VERSION_EDGE: [char; 5] = [' ', '\t', '\r', '\x0b', '\x0c'];

/// Seconds since the epoch, like `time.time()`.
pub fn now_seconds() -> f64 {
    seconds_of(SystemTime::now()).unwrap_or(0.0)
}

fn seconds_of(time: SystemTime) -> Option<f64> {
    let since = time.duration_since(UNIX_EPOCH).ok()?;
    Some(since.as_secs() as f64 + f64::from(since.subsec_nanos()) * 1e-9)
}

/// `installed_version`: the first line of `~/.claude/scripts/VERSION`.
fn installed_version(home: &Path) -> String {
    let path = home.join(".claude").join("scripts").join("VERSION");
    let Ok(bytes) = std::fs::read(path) else {
        return UNKNOWN_VERSION.to_string();
    };
    let content = String::from_utf8_lossy(&bytes);
    let first = content
        .split('\n')
        .next()
        .unwrap_or("")
        .trim_matches(VERSION_EDGE);
    if first.is_empty() {
        UNKNOWN_VERSION.to_string()
    } else {
        first.to_string()
    }
}

/// `_display_path`: the path with the home folder shown as `~`.
fn display_path(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.to_string_lossy().replace('\\', "/")),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

/// `_file_entry`: name, shown path, size and mtime of one data file; nulls when it is missing.
fn file_entry(name: &str, path: &Path, home: &Path) -> Value {
    let found = std::fs::metadata(path).ok();
    let size = found
        .as_ref()
        .map_or(Value::Null, |m| count(m.len() as usize));
    let mtime = found
        .and_then(|m| m.modified().ok())
        .and_then(seconds_of)
        .map_or(Value::Null, Value::Float);
    dict(vec![
        ("name", text(name)),
        ("path", text(&display_path(path, home))),
        ("bytes", size),
        ("mtime", mtime),
    ])
}

fn data_files(state_dir: &Path) -> Vec<(&'static str, PathBuf)> {
    vec![
        ("log.jsonl", state_dir.join("log.jsonl")),
        (
            "session-outcomes.jsonl",
            state_dir.join("session-outcomes.jsonl"),
        ),
        ("config.json", state_dir.join("config.json")),
    ]
}

/// `info_payload`: server identity, version, uptime and the data files it reads.
pub fn info_value(port: u16, started_at: f64, state_dir: &Path) -> Value {
    let home = ctx_guard_common::home();
    let files = data_files(state_dir)
        .iter()
        .map(|(name, path)| file_entry(name, path, &home))
        .collect();
    dict(vec![
        ("server", text("rust")),
        ("version", text(&installed_version(&home))),
        ("started_at", Value::Float(started_at)),
        ("uptime_s", Value::Float(now_seconds() - started_at)),
        ("port", count(usize::from(port))),
        ("pid", count(std::process::id() as usize)),
        ("files", Value::List(files)),
    ])
}

#[cfg(test)]
mod tests {
    use super::{data_files, display_path, file_entry, installed_version};
    use ctx_guard_common::pyjson::Value;
    use std::path::Path;

    #[test]
    fn shows_the_home_folder_as_tilde() {
        let shown = display_path(Path::new("/h/me/.claude/x.json"), Path::new("/h/me"));
        assert_eq!(shown, "~/.claude/x.json");
        assert_eq!(
            display_path(Path::new("/other/x"), Path::new("/h/me")),
            "/other/x"
        );
    }

    #[test]
    fn a_missing_file_has_null_size_and_mtime() {
        let entry = file_entry(
            "log.jsonl",
            Path::new("/nonexistent/log.jsonl"),
            Path::new("/h"),
        );
        assert_eq!(entry.get("bytes"), Some(&Value::Null));
        assert_eq!(entry.get("mtime"), Some(&Value::Null));
    }

    #[test]
    fn a_missing_version_file_reads_as_unknown() {
        assert_eq!(installed_version(Path::new("/nonexistent/home")), "unknown");
    }

    #[test]
    fn lists_the_three_data_files_in_order() {
        let names: Vec<&str> = data_files(Path::new("/s")).iter().map(|f| f.0).collect();
        assert_eq!(
            names,
            ["log.jsonl", "session-outcomes.jsonl", "config.json"]
        );
    }
}
