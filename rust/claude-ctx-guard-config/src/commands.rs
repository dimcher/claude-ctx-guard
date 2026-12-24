use crate::keys::{key_names, preset, tuning_key_names, validate, Num, PRESET_NAMES};
use crate::prompt::Prompt;
use crate::resolve::resolve;
use crate::store::{
    config_path, get, load_config, load_config_to_change, remove, save_config, set, state_dir,
    Dict, Refusal, DUMP_DEPTH, WIZARD_DUMP_DEPTH,
};
use crate::{say, warn, Crash, Outcome};
use ctx_guard_common::pyint::{py_strip, PyInt};
use ctx_guard_common::pyjson::{py_float_repr, Value};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const CYAN: &str = "\x1b[36m";
const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const RED: &str = "\x1b[31m";
const DIM: &str = "\x1b[2m";
const NC: &str = "\x1b[0m";

fn source_tag(source: &str) -> String {
    match source {
        "env" => format!("{YELLOW}[env]{NC}"),
        "config.json" => format!("{GREEN}[config.json]{NC}"),
        _ => format!("{DIM}[default]{NC}"),
    }
}

pub fn show() -> Outcome {
    let mut rows = Vec::new();
    for key in key_names() {
        rows.push((key, resolve(key)?));
    }
    let width = rows
        .iter()
        .map(|(key, _)| key.chars().count())
        .max()
        .unwrap_or(0);
    rows.sort_by(|a, b| a.0.cmp(b.0));
    say(&format!("\n{CYAN}=== Effective Settings ==={NC}\n"));
    for (key, found) in rows {
        let value = found.value_text();
        let tag = source_tag(found.source);
        say(&format!("  {key:<width$}  {value:<10}  {tag}"));
    }
    say(&format!("\n{DIM}Config file: {}{NC}\n", config_path()));
    Ok(0)
}

/// `str(x)` for the JSON types `int(x)` accepts.
fn value_text(value: &Value) -> String {
    match value {
        Value::Int(digits) => digits.clone(),
        Value::Float(x) => py_float_repr(*x),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Str(text) => text.clone(),
        _ => String::new(),
    }
}

/// Python's `int(x)` on a config value: `None` where it raises `ValueError` or `TypeError`.
fn py_int(value: &Value) -> Result<Option<PyInt>, Crash> {
    Ok(match value {
        Value::Int(digits) | Value::Str(digits) => PyInt::parse(digits),
        Value::Bool(flag) => Some(PyInt::from_i64(i64::from(*flag))),
        Value::Float(x) if x.is_infinite() => {
            return Err(Crash(
                "OverflowError: cannot convert float infinity to integer".into(),
            ))
        }
        Value::Float(x) => PyInt::from_f64_trunc(*x),
        _ => None,
    })
}

fn present<'a>(cfg: &'a Dict, key: &str) -> Option<&'a Value> {
    get(cfg, key).filter(|value| !matches!(value, Value::Null))
}

/// `cross_validate`: warns when the threshold is not below the ceiling.
fn cross_validate(cfg: &Dict) -> Result<Vec<String>, Crash> {
    let (Some(tokens), Some(ceiling)) = (
        present(cfg, "idle_compact_tokens"),
        present(cfg, "idle_compact_ceiling"),
    ) else {
        return Ok(Vec::new());
    };
    let Some(low) = py_int(tokens)? else {
        return Ok(Vec::new());
    };
    let Some(high) = py_int(ceiling)? else {
        return Ok(Vec::new());
    };
    if low < high {
        return Ok(Vec::new());
    }
    Ok(vec![format!(
        "idle_compact_tokens ({}) >= idle_compact_ceiling ({}). Threshold should be less than ceiling.",
        value_text(tokens),
        value_text(ceiling)
    )])
}

const COMPILED_RECALL_NOTE: &str = "the compiled recall hook is keyword-only and ignores recall_vectors. For meaning search run the Python hook: export CTX_GUARD_COMPILED=off before starting Claude Code.";

const VECTORS_BUDGET_NOTE: &str = "meaning search needs time to load the model. Set HOOK_TIME_BUDGET_MS to at least 1600 (default 800), for example: export HOOK_TIME_BUDGET_MS=2000";

fn compiled_recall_is_wired() -> bool {
    let name = if cfg!(windows) {
        "recall.exe"
    } else {
        "recall"
    };
    let installed = ctx_guard_common::home_path(&format!(".claude/scripts/bin/{name}")).exists();
    installed && std::env::var("CTX_GUARD_COMPILED").as_deref() != Ok("off")
}

fn compiled_recall_notes(key: &str, value: &Num) -> Vec<String> {
    let turned_on = key == "recall_vectors" && matches!(value, Num::Int(n) if n.to_string() == "1");
    if !turned_on {
        return Vec::new();
    }
    let mut notes = vec![VECTORS_BUDGET_NOTE.to_string()];
    if compiled_recall_is_wired() {
        notes.push(COMPILED_RECALL_NOTE.to_string());
    }
    notes
}

/// Exit 1 with the reason when config.json is broken, so its text stays as it is.
fn refuse(refusal: Refusal) -> Outcome {
    match refusal {
        Refusal::Crash(crash) => Err(crash),
        Refusal::Unreadable(message) => {
            warn(&format!("{RED}Error: {message}{NC}"));
            Ok(1)
        }
    }
}

pub fn set_value(key: &str, raw: &str, depth: usize) -> Outcome {
    let value: Num = match validate(key, raw) {
        Ok(value) => value,
        Err(message) => {
            warn(&format!("{RED}Error: {message}{NC}"));
            return Ok(1);
        }
    };
    let mut cfg = match load_config_to_change() {
        Ok(cfg) => cfg,
        Err(refusal) => return refuse(refusal),
    };
    set(&mut cfg, key, value.to_json());
    let mut warnings = cross_validate(&cfg)?;
    warnings.extend(compiled_recall_notes(key, &value));
    for warning in warnings {
        say(&format!("{YELLOW}Warning: {warning}{NC}"));
    }
    save_config(&cfg, depth)?;
    let found = resolve(key)?;
    say(&format!(
        "{GREEN}Set {key} = {} [{}]{NC}",
        found.value_text(),
        found.source
    ));
    Ok(0)
}

fn sorted_keys(cfg: &Dict) -> Vec<&str> {
    let mut keys: Vec<&str> = cfg.iter().map(|(key, _)| key.as_str()).collect();
    keys.sort_unstable();
    keys
}

fn reset_all(cfg: &Dict, prompt: &mut Prompt) -> Outcome {
    if cfg.is_empty() {
        say(&format!("{DIM}No overrides in config.json.{NC}"));
        return Ok(0);
    }
    say(&format!(
        "Keys in config.json: {}",
        sorted_keys(cfg).join(", ")
    ));
    let answer = prompt.ask("Clear all overrides? [y/N] ")?.to_lowercase();
    if answer != "y" && answer != "yes" {
        say("Cancelled.");
        return Ok(0);
    }
    save_config(&Vec::new(), DUMP_DEPTH)?;
    say(&format!("{GREEN}Cleared all overrides.{NC}"));
    Ok(0)
}

fn reset_key(mut cfg: Dict, key: &str) -> Outcome {
    if get(&cfg, key).is_none() {
        say(&format!(
            "{DIM}'{key}' not in config.json (using env/default).{NC}"
        ));
        return Ok(0);
    }
    remove(&mut cfg, key);
    save_config(&cfg, DUMP_DEPTH)?;
    let found = resolve(key)?;
    say(&format!(
        "{GREEN}Reset {key} -> {} [{}]{NC}",
        found.value_text(),
        found.source
    ));
    Ok(0)
}

pub fn reset(key: Option<&str>, prompt: &mut Prompt) -> Outcome {
    let cfg = match load_config_to_change() {
        Ok(cfg) => cfg,
        Err(refusal) => return refuse(refusal),
    };
    match key {
        None => reset_all(&cfg, prompt),
        Some(key) => reset_key(cfg, key),
    }
}

pub fn apply_preset(name: &str, depth: usize) -> Outcome {
    let name = name.to_lowercase();
    let Some(values) = preset(&name) else {
        warn(&format!(
            "{RED}Unknown preset '{name}'. Valid: {}{NC}",
            PRESET_NAMES.join(", ")
        ));
        return Ok(1);
    };
    let mut cfg = match load_config_to_change() {
        Ok(cfg) => cfg,
        Err(refusal) => return refuse(refusal),
    };
    for (key, value) in &values {
        set(&mut cfg, key, value.to_json());
    }
    save_config(&cfg, depth)?;
    say(&format!("{GREEN}Applied '{name}' preset:{NC}"));
    let mut sorted = values;
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    for (key, value) in sorted {
        say(&format!("  {key}: {value}"));
    }
    Ok(0)
}

fn wizard_menu() -> Result<(), Crash> {
    for (index, key) in tuning_key_names().into_iter().enumerate() {
        let found = resolve(key)?;
        let default = crate::keys::default_value(key).map_or_else(String::new, |v| v.to_string());
        say(&format!("  {}) {key}", index + 1));
        say(&format!(
            "     Current: {} [{}]  Default: {default}",
            found.value_text(),
            found.source
        ));
    }
    say("\n  5) Apply preset");
    say("  6) Cancel\n");
    Ok(())
}

fn wizard_preset(prompt: &mut Prompt) -> Outcome {
    say(&format!("  Presets: {}", PRESET_NAMES.join(", ")));
    let name = py_strip(&prompt.ask("Preset name: ")?).to_lowercase();
    if PRESET_NAMES.contains(&name.as_str()) {
        return apply_preset(&name, WIZARD_DUMP_DEPTH);
    }
    warn(&format!("{RED}Unknown preset.{NC}"));
    Ok(0)
}

/// `int(choice) - 1` when it names one of the keys.
fn chosen_key(choice: &str) -> Option<&'static str> {
    let keys = tuning_key_names();
    let number = PyInt::parse(choice)?;
    (1..=keys.len())
        .find(|n| number.cmp_i64(*n as i64).is_eq())
        .map(|n| keys[n - 1])
}

fn wizard_value(key: &str, prompt: &mut Prompt) -> Outcome {
    let current = resolve(key)?.value_text();
    let answer = prompt.ask(&format!("New value for {key} [{current}]: "))?;
    let raw = py_strip(&answer);
    if raw.is_empty() {
        say("Unchanged.");
        return Ok(0);
    }
    set_value(key, raw, WIZARD_DUMP_DEPTH)
}

const RECALL_FILES: [&str; 4] = [
    "recall.db",
    "recall.db-wal",
    "recall.db-shm",
    "recall-state",
];

fn recall_leftovers() -> Vec<PathBuf> {
    let state = PathBuf::from(state_dir());
    RECALL_FILES
        .iter()
        .map(|name| state.join(name))
        .filter(|path| path.symlink_metadata().is_ok())
        .collect()
}

fn remove_path(path: &Path) -> io::Result<()> {
    let is_folder = path.symlink_metadata()?.file_type().is_dir();
    if is_folder {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// `recall purge`: deletes recall's index files and its saved state folder.
pub fn recall_purge() -> Outcome {
    let found = recall_leftovers();
    if found.is_empty() {
        say(&format!("{DIM}No recall index or state to delete.{NC}"));
        return Ok(0);
    }
    for path in &found {
        if let Err(error) = remove_path(path) {
            warn(&format!("{RED}Error: {error}{NC}"));
            return Ok(1);
        }
    }
    say(&format!(
        "{GREEN}Deleted the recall index and its saved state.{NC}"
    ));
    Ok(0)
}

pub fn wizard(prompt: &mut Prompt) -> Outcome {
    say(&format!("\n{CYAN}=== Threshold Wizard ==={NC}\n"));
    load_config()?;
    wizard_menu()?;
    let choice = py_strip(&prompt.ask("Choose [1-6]: ")?).to_string();
    match choice.as_str() {
        "6" => {
            say("Cancelled.");
            Ok(0)
        }
        "5" => wizard_preset(prompt),
        _ => match chosen_key(&choice) {
            Some(key) => wizard_value(key, prompt),
            None => {
                warn(&format!("{RED}Invalid choice.{NC}"));
                Ok(1)
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{chosen_key, cross_validate, py_int};
    use ctx_guard_common::pyjson::Value;

    fn cfg(tokens: Value, ceiling: Value) -> Vec<(String, Value)> {
        vec![
            ("idle_compact_tokens".into(), tokens),
            ("idle_compact_ceiling".into(), ceiling),
        ]
    }

    #[test]
    fn warns_only_when_threshold_reaches_ceiling() {
        let int = |n: &str| Value::Int(n.into());
        assert!(cross_validate(&cfg(int("1"), int("2")))
            .ok()
            .unwrap()
            .is_empty());
        let warned = cross_validate(&cfg(Value::Str(" 9 ".into()), Value::Bool(true)))
            .ok()
            .unwrap();
        assert_eq!(
            warned,
            ["idle_compact_tokens ( 9 ) >= idle_compact_ceiling (True). Threshold should be less than ceiling."]
        );
        assert!(
            cross_validate(&cfg(Value::Float(f64::NAN), Value::Float(f64::INFINITY)))
                .ok()
                .unwrap()
                .is_empty()
        );
        assert!(cross_validate(&cfg(Value::Float(f64::INFINITY), int("1"))).is_err());
        assert!(cross_validate(&cfg(Value::Null, int("1")))
            .ok()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn treats_containers_as_type_errors() {
        assert!(py_int(&Value::List(Vec::new())).ok().unwrap().is_none());
    }

    #[test]
    fn picks_wizard_keys_by_number() {
        assert_eq!(chosen_key(" +1"), Some("idle_compact_tokens"));
        assert_eq!(chosen_key("4"), Some("idle_compact_wait"));
        assert_eq!(chosen_key("0"), None);
        assert_eq!(chosen_key("x"), None);
    }
}
