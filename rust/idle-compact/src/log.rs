//! The hook's event log: `log.jsonl` lines shaped `{"ts", "hook", ...fields}`.
use ctx_guard_common::{now_secs, state_dir};
use serde_json::{json, Map, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;

pub(crate) const HOOK: &str = "idle-compact";

fn log_line(fields: Value) -> String {
    let mut line = Map::new();
    line.insert("ts".into(), json!(now_secs()));
    line.insert("hook".into(), json!(HOOK));
    if let Value::Object(map) = fields {
        line.extend(map);
    }
    format!("{}\n", ctx_guard_common::pyjson::py_dumps(&Value::Object(line)))
}

pub fn log(fields: Value) {
    let dir = state_dir();
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let _ = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("log.jsonl"))
        .and_then(|mut file| file.write_all(log_line(fields).as_bytes()));
}

pub fn merged(base: Value, extra: Map<String, Value>) -> Value {
    match base {
        Value::Object(mut map) => {
            map.extend(extra);
            Value::Object(map)
        }
        other => other,
    }
}
