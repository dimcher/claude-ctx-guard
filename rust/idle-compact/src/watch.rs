//! Follows the transcript from a byte offset and tells real activity apart from idle bookkeeping lines.
use crate::pyfmt::{io_text, round_to, str_of, strip, truthy, R};
use crate::transcript::{decode_ignoring_errors, is_compact_marker, parse_entry, Entry};
use ctx_guard_common::now_secs;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};

const ACTIVITY_TYPES: [&str; 5] = [
    "user",
    "assistant",
    "attachment",
    "queue-operation",
    "progress",
];
const ACTIVITY_TYPE_PREFIX: &str = "api-request";
const ACTIVITY_SYSTEM_SUBTYPES: [&str; 2] = ["local_command", "compact_boundary"];

pub struct IdleWatch {
    path: String,
    offset: u64,
    start: f64,
    ignored: BTreeMap<String, u64>,
    activity: Option<(Value, Value)>,
    skip_fragment: bool,
}

pub fn file_size(path: &str) -> R<u64> {
    fs::metadata(path)
        .map(|meta| meta.len())
        .map_err(|error| io_text(&error, path))
}

fn open_at(path: &str, offset: u64) -> R<File> {
    let mut file = File::open(path).map_err(|error| io_text(&error, path))?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|error| io_text(&error, path))?;
    Ok(file)
}

/// The complete lines appended after `offset` and the offset just past the last newline.
fn read_new_lines(path: &str, offset: u64) -> R<(Vec<String>, u64)> {
    let mut data = Vec::new();
    open_at(path, offset)?
        .read_to_end(&mut data)
        .map_err(|error| io_text(&error, path))?;
    let end = data
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |index| index + 1);
    let lines = data[..end]
        .split(|byte| *byte == b'\n')
        .map(decode_ignoring_errors)
        .filter(|line| !strip(line).is_empty())
        .collect();
    Ok((lines, offset + end as u64))
}

fn starts_mid_line(path: &str, offset: u64) -> R<bool> {
    if offset == 0 {
        return Ok(false);
    }
    let mut byte = [0u8; 1];
    open_at(path, offset - 1)?
        .read(&mut byte)
        .map_err(|error| io_text(&error, path))?;
    Ok(byte[0] != b'\n')
}

fn is_activity(entry: Option<&Entry>) -> bool {
    let Some(entry) = entry else {
        return true;
    };
    let kind = entry.get("type").map_or_else(String::new, str_of);
    if ACTIVITY_TYPES.contains(&kind.as_str()) || kind.starts_with(ACTIVITY_TYPE_PREFIX) {
        return true;
    }
    let subtype = entry.get("subtype").and_then(Value::as_str).unwrap_or("");
    kind == "system" && ACTIVITY_SYSTEM_SUBTYPES.contains(&subtype)
}

fn entry_label(entry: &Entry) -> String {
    if entry.is_empty() {
        return "unparsed".to_string();
    }
    ["subtype", "operation", "type"]
        .iter()
        .filter_map(|key| entry.get(*key))
        .find(|value| truthy(value))
        .map_or_else(|| "unknown".to_string(), str_of)
}

fn truncated_activity() -> (Value, Value) {
    (json!("truncated"), Value::Null)
}

fn partial_line_activity() -> (Value, Value) {
    (json!("partial-line"), Value::Null)
}

fn activity_of(entry: Option<&Entry>) -> (Value, Value) {
    let last_type = entry
        .and_then(|e| e.get("type"))
        .cloned()
        .unwrap_or_else(|| json!("unparsed"));
    let last_subtype = entry
        .and_then(|e| e.get("subtype"))
        .cloned()
        .unwrap_or(Value::Null);
    (last_type, last_subtype)
}

impl IdleWatch {
    pub fn new(path: &str, offset: u64, start: f64) -> R<Self> {
        Ok(IdleWatch {
            path: path.to_string(),
            offset,
            start,
            ignored: BTreeMap::new(),
            activity: None,
            skip_fragment: starts_mid_line(path, offset)?,
        })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn check(&mut self) -> R<bool> {
        if file_size(&self.path)? < self.offset {
            return Ok(self.stop(truncated_activity()));
        }
        let (mut lines, offset) = read_new_lines(&self.path, self.offset)?;
        self.offset = offset;
        if self.skip_fragment && !lines.is_empty() {
            lines.remove(0);
            self.skip_fragment = false;
        }
        Ok(lines.iter().all(|line| self.accept(parse_entry(line))))
    }

    pub fn settled(&mut self) -> R<bool> {
        if file_size(&self.path)? > self.offset {
            return Ok(self.stop(partial_line_activity()));
        }
        Ok(true)
    }

    /// True once a compact boundary line shows up past the tracked offset; moves the offset past what it read.
    pub fn saw_compact_marker(&mut self) -> R<bool> {
        let (lines, offset) = read_new_lines(&self.path, self.offset)?;
        self.offset = offset;
        Ok(lines
            .iter()
            .filter_map(|line| parse_entry(line))
            .any(|entry| is_compact_marker(&entry)))
    }

    fn accept(&mut self, entry: Option<Entry>) -> bool {
        if is_activity(entry.as_ref()) {
            return self.stop(activity_of(entry.as_ref()));
        }
        let label = entry
            .as_ref()
            .map_or_else(|| "unparsed".to_string(), entry_label);
        *self.ignored.entry(label).or_insert(0) += 1;
        true
    }

    fn stop(&mut self, activity: (Value, Value)) -> bool {
        self.activity = Some(activity);
        false
    }

    pub fn details(&self) -> Map<String, Value> {
        let mut found = Map::new();
        if !self.ignored.is_empty() {
            found.insert("ignored".into(), json!(self.ignored));
        }
        if let Some((last_type, last_subtype)) = &self.activity {
            found.insert("last_type".into(), last_type.clone());
            found.insert("last_subtype".into(), last_subtype.clone());
            found.insert(
                "seconds_after_idle".into(),
                json!(round_to(now_secs() - self.start, 1)),
            );
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn entry(value: Value) -> Entry {
        value.as_object().cloned().unwrap_or_default()
    }

    fn temp_file(name: &str, content: &str) -> String {
        let path = std::env::temp_dir().join(format!(
            "idle-compact-watch-{}-{}",
            std::process::id(),
            name
        ));
        let _ = File::create(&path).and_then(|mut f| f.write_all(content.as_bytes()));
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn user_and_api_request_lines_are_activity() {
        assert!(is_activity(Some(&entry(json!({"type": "user"})))));
        assert!(is_activity(Some(&entry(json!({"type": "api-request-x"})))));
        assert!(is_activity(None));
    }

    #[test]
    fn bookkeeping_lines_are_not_activity() {
        assert!(!is_activity(Some(&entry(
            json!({"type": "system", "subtype": "away_summary"})
        ))));
        assert!(!is_activity(Some(&entry(json!({"type": "ai-title"})))));
        assert!(is_activity(Some(&entry(
            json!({"type": "system", "subtype": "local_command"})
        ))));
    }

    #[test]
    fn labels_prefer_subtype_then_operation_then_type() {
        assert_eq!(
            entry_label(&entry(json!({"type": "t", "subtype": "s"}))),
            "s"
        );
        assert_eq!(
            entry_label(&entry(json!({"type": "t", "operation": "o"}))),
            "o"
        );
        assert_eq!(entry_label(&entry(json!({"x": 1}))), "unknown");
        assert_eq!(entry_label(&entry(json!({}))), "unparsed");
    }

    #[test]
    fn ignored_lines_are_counted_and_activity_stops_the_scan() {
        let content = "{\"type\":\"ai-title\"}\n{\"type\":\"ai-title\"}\n{\"type\":\"user\"}\n{\"type\":\"ai-title\"}\n";
        let path = temp_file("a", content);
        let mut watch = IdleWatch::new(&path, 0, now_secs()).expect("watch");
        assert!(!watch.check().expect("check"));
        let details = watch.details();
        assert_eq!(details["ignored"], json!({"ai-title": 2}));
        assert_eq!(details["last_type"], json!("user"));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn truncated_file_stops_the_watch() {
        let path = temp_file("b", "{}\n");
        let mut watch = IdleWatch::new(&path, 100, now_secs()).expect("watch");
        assert!(!watch.check().expect("check"));
        assert_eq!(watch.details()["last_type"], json!("truncated"));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn partial_trailing_line_is_not_settled() {
        let path = temp_file("c", "{\"type\":\"ai-title\"}\n{\"type");
        let mut watch = IdleWatch::new(&path, 0, now_secs()).expect("watch");
        assert!(watch.check().expect("check"));
        assert!(!watch.settled().expect("settled"));
        assert_eq!(watch.details()["last_type"], json!("partial-line"));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn first_fragment_after_a_mid_line_offset_is_skipped() {
        let path = temp_file("d", "{\"type\":\"user\"}\n{\"type\":\"ai-title\"}\n");
        let mut watch = IdleWatch::new(&path, 5, now_secs()).expect("watch");
        assert!(watch.check().expect("check"));
        let _ = fs::remove_file(path);
    }
}
