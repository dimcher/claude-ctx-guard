use crate::keys::{cast_text, clamp, default_value, in_range, json_number, value_type, Num};
use crate::store::{calibrated_path, get, load_config, load_dict};
use crate::Crash;
use ctx_guard_common::config::{ValueType, ENV_MAP, PROJECT_KEY_MAP};
use ctx_guard_common::pyerror::{class_name, strerror};
use ctx_guard_common::pyjson::Value;
use std::env;

/// What `resolve(key)` returns: the value (`None` for an unknown key) and where it came from.
pub struct Resolved {
    pub value: Option<Num>,
    pub source: &'static str,
}

impl Resolved {
    pub fn value_text(&self) -> String {
        self.value
            .as_ref()
            .map_or_else(|| "None".to_string(), Num::to_string)
    }
}

fn lookup(table: &[(&'static str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

fn from_env(key: &str, kind: ValueType) -> Option<Num> {
    let raw = env::var_os(lookup(&ENV_MAP, key)?)?;
    cast_text(kind, raw.to_str()?).filter(|value| in_range(key, value))
}

fn from_config_json(key: &str, kind: ValueType) -> Result<Option<Num>, Crash> {
    let cfg = load_config()?;
    Ok(get(&cfg, key)
        .and_then(|raw| json_number(kind, raw))
        .filter(|value| in_range(key, value)))
}

/// `os.getcwd()`, which raises when the working folder is gone.
fn cwd_key() -> Result<String, Crash> {
    env::current_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|error| {
            let code = error.raw_os_error().unwrap_or(2);
            Crash(format!(
                "{}: [Errno {code}] {}",
                class_name(&error),
                strerror(&error)
            ))
        })
}

fn from_calibrated(key: &str, kind: ValueType) -> Result<Option<Num>, Crash> {
    let Some(cal_key) = lookup(&PROJECT_KEY_MAP, key) else {
        return Ok(None);
    };
    let calibrated = load_dict(&calibrated_path())?;
    let cwd = cwd_key()?;
    let Some(Value::Dict(project)) = get(&calibrated, &cwd) else {
        return Ok(None);
    };
    Ok(get(project, cal_key)
        .and_then(|raw| json_number(kind, raw))
        .map(|value| clamp(key, kind, value)))
}

fn found(value: Num, source: &'static str) -> Resolved {
    Resolved {
        value: Some(value),
        source,
    }
}

/// `resolve(key)`: env var, then config.json, then calibrated, then the default.
pub fn resolve(key: &str) -> Result<Resolved, Crash> {
    let Some(kind) = value_type(key) else {
        load_config()?;
        return Ok(Resolved {
            value: None,
            source: "default",
        });
    };
    if let Some(value) = from_env(key, kind) {
        return Ok(found(value, "env"));
    }
    if let Some(value) = from_config_json(key, kind)? {
        return Ok(found(value, "config.json"));
    }
    if let Some(value) = from_calibrated(key, kind)? {
        return Ok(found(value, "calibrated"));
    }
    Ok(Resolved {
        value: default_value(key),
        source: "default",
    })
}
