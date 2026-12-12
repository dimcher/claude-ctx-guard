//! The hook's event log: `log.jsonl` lines shaped `{"ts", "hook", ...fields}`.
use ctx_guard_common::{now_secs, state_dir};
use serde_json::{json, Map, Value};

pub(crate) const HOOK: &str = "idle-compact";

fn log_line(fields: Value) -> String {
    let mut line = Map::new();
    line.insert("ts".into(), json!(now_secs()));
    line.insert("hook".into(), json!(HOOK));
    if let Value::Object(map) = fields {
        line.extend(map);
    }
    ctx_guard_common::pyjson::py_dumps(&Value::Object(line))
}

pub fn log(fields: Value) {
    let _ =
        ctx_guard_common::logfile::append_line(&state_dir().join("log.jsonl"), &log_line(fields));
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
