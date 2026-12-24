use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use ctx_guard_common::logfile::temp_path_for;
use ctx_guard_common::pyjson::{self, Value};
use ctx_guard_common::replace_file;
use ctx_guard_common::state_dir;
use recall_core::db::{create_private_dirs_for, REDACT_VERSION};
use recall_core::error::{RecallError, Result};

pub const MAX_PENDING: usize = 20;
const SESSION_KEY_MAX_CHARS: usize = 64;

pub type Pending = Vec<Value>;

/// The saved state of one session: a JSON object that keeps key order and keys this version does not know.
#[derive(Clone, PartialEq, Default)]
pub struct State(pub Vec<(String, Value)>);

pub fn int(number: i64) -> Value {
    Value::Int(number.to_string())
}

fn non_negative(value: &Value) -> Option<i64> {
    match value {
        Value::Int(digits) => digits.parse::<i64>().ok().filter(|n| *n >= 0),
        _ => None,
    }
}

/// An integer item of a pending boundary, or the TypeError Python raises when it is not one.
pub fn pending_int(item: &[Value], index: usize) -> Result<i64> {
    match item.get(index) {
        Some(Value::Int(digits)) => digits
            .parse::<i64>()
            .map_err(|_| RecallError::Python("OverflowError")),
        Some(Value::Bool(flag)) => Ok(i64::from(*flag)),
        _ => Err(RecallError::Python("TypeError")),
    }
}

impl State {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.iter().find(|(name, _)| name == key).map(|(_, v)| v)
    }

    pub fn set(&mut self, key: &str, value: Value) {
        match self.0.iter_mut().find(|(name, _)| name == key) {
            Some(slot) => slot.1 = value,
            None => self.0.push((key.to_string(), value)),
        }
    }

    pub fn int_field(&self, key: &str) -> i64 {
        self.get(key).and_then(non_negative).unwrap_or(0)
    }

    pub fn pending(&self) -> Vec<Pending> {
        let Some(Value::List(items)) = self.get("pending") else {
            return Vec::new();
        };
        items.iter().filter_map(normalized_pending).collect()
    }

    pub fn set_pending(&mut self, pending: Vec<Pending>) {
        let items = pending.into_iter().map(Value::List).collect();
        self.set("pending", Value::List(items));
    }

    pub fn has_pending(&self) -> bool {
        !self.pending().is_empty()
    }

    pub fn spills(&self) -> Vec<String> {
        match self.get("spills") {
            Some(Value::List(items)) => items
                .iter()
                .filter_map(|item| match item {
                    Value::Str(path) => Some(path.clone()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn set_spills(&mut self, spills: Vec<String>) {
        self.set(
            "spills",
            Value::List(spills.into_iter().map(Value::Str).collect()),
        );
    }

    pub fn project(&self) -> String {
        match self.get("project") {
            Some(Value::Str(name)) => name.clone(),
            _ => String::new(),
        }
    }

    pub fn since_compact(&self) -> Option<i64> {
        match self.get("since_compact") {
            Some(Value::Int(digits)) => digits.parse().ok(),
            _ => None,
        }
    }
}

fn normalized_pending(item: &Value) -> Option<Pending> {
    let Value::List(parts) = item else {
        return None;
    };
    if parts.len() < 3 {
        return None;
    }
    let failures = parts.get(3).cloned().unwrap_or_else(|| int(0));
    let mut normalized = parts[..3].to_vec();
    normalized.push(failures);
    Some(normalized)
}

fn session_key(session_id: &str) -> String {
    session_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(SESSION_KEY_MAX_CHARS)
        .collect()
}

pub fn state_dir_path() -> PathBuf {
    state_dir().join("recall-state")
}

pub fn state_file(session_id: &str) -> PathBuf {
    state_dir_path().join(format!("{}.json", session_key(session_id)))
}

/// The saved state, or None when this session has none yet.
pub fn load_state(path: &Path) -> Option<State> {
    let bytes = fs::read(path).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    match pyjson::parse(&text) {
        Ok(Value::Dict(pairs)) => Some(State(pairs)),
        _ => None,
    }
}

#[cfg(unix)]
fn private_write_options() -> fs::OpenOptions {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true).mode(0o600);
    options
}

#[cfg(not(unix))]
fn private_write_options() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    options
}

/// Write the state with owner-only access.
pub fn save_state(path: &Path, state: &State) -> Result<()> {
    create_private_dirs_for(path)?;
    let temp = temp_path_for(path);
    let text = pyjson::dumps(&Value::Dict(state.0.clone()), true);
    let mut out = private_write_options().open(&temp)?;
    out.write_all(text.as_bytes())?;
    drop(out);
    replace_file(&temp, path)?;
    Ok(())
}

pub fn redact_version_value() -> Value {
    int(REDACT_VERSION as i64)
}

pub fn is_current_redact_version(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Int(digits)) => digits.parse::<f64>().is_ok_and(|n| n == REDACT_VERSION),
        Some(Value::Float(number)) => *number == REDACT_VERSION,
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)) == REDACT_VERSION,
        _ => false,
    }
}
