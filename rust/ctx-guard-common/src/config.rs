//! Run-time config resolution: env var > config.json > calibrated_thresholds.json (per project) > default.
//! Any unreadable or badly typed source is skipped, never an error.
use crate::fsutil::read_json_object;
use crate::state_dir;
use serde_json::{Map, Value};
use std::env;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ConfigValue {
    Int(i64),
    Float(f64),
    Text(&'static str),
}

impl ConfigValue {
    pub fn as_i64(self) -> i64 {
        match self {
            ConfigValue::Int(i) => i,
            ConfigValue::Float(f) => f as i64,
            ConfigValue::Text(_) => 0,
        }
    }

    pub fn as_f64(self) -> f64 {
        match self {
            ConfigValue::Int(i) => i as f64,
            ConfigValue::Float(f) => f,
            ConfigValue::Text(_) => 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueType {
    Int,
    Float,
    Choice,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Env,
    ConfigJson,
    Calibrated,
    Default,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Env => "env",
            Source::ConfigJson => "config.json",
            Source::Calibrated => "calibrated",
            Source::Default => "default",
        }
    }
}

pub const PROJECT_KEY_MAP: [(&str, &str); 2] = [
    ("idle_compact_tokens", "compact_threshold"),
    ("idle_compact_ceiling", "ceiling"),
];

pub const DEFAULTS: [(&str, ConfigValue); 12] = [
    ("idle_compact_tokens", ConfigValue::Int(60000)),
    ("idle_compact_ceiling", ConfigValue::Int(120000)),
    ("idle_compact_cache_ratio", ConfigValue::Float(0.85)),
    ("idle_compact_wait", ConfigValue::Int(300)),
    ("recall_enabled", ConfigValue::Int(0)),
    ("recall_prompts", ConfigValue::Int(3)),
    ("recall_max_snippets", ConfigValue::Int(2)),
    ("recall_max_chars", ConfigValue::Int(6000)),
    ("recall_tokenizer", ConfigValue::Text("unicode61")),
    ("recall_scope", ConfigValue::Text("session")),
    ("recall_vectors", ConfigValue::Int(0)),
    (
        "recall_vector_model",
        ConfigValue::Text("minishlab/potion-base-8M"),
    ),
];

pub const ENV_MAP: [(&str, &str); 12] = [
    ("idle_compact_tokens", "IDLE_COMPACT_TOKENS"),
    ("idle_compact_ceiling", "IDLE_COMPACT_CEILING"),
    ("idle_compact_cache_ratio", "IDLE_COMPACT_CACHE_RATIO"),
    ("idle_compact_wait", "IDLE_COMPACT_WAIT"),
    ("recall_enabled", "RECALL_ENABLED"),
    ("recall_prompts", "RECALL_PROMPTS"),
    ("recall_max_snippets", "RECALL_MAX_SNIPPETS"),
    ("recall_max_chars", "RECALL_MAX_CHARS"),
    ("recall_tokenizer", "RECALL_TOKENIZER"),
    ("recall_scope", "RECALL_SCOPE"),
    ("recall_vectors", "RECALL_VECTORS"),
    ("recall_vector_model", "RECALL_VECTOR_MODEL"),
];

pub const TYPES: [(&str, ValueType); 12] = [
    ("idle_compact_tokens", ValueType::Int),
    ("idle_compact_ceiling", ValueType::Int),
    ("idle_compact_cache_ratio", ValueType::Float),
    ("idle_compact_wait", ValueType::Int),
    ("recall_enabled", ValueType::Int),
    ("recall_prompts", ValueType::Int),
    ("recall_max_snippets", ValueType::Int),
    ("recall_max_chars", ValueType::Int),
    ("recall_tokenizer", ValueType::Choice),
    ("recall_scope", ValueType::Choice),
    ("recall_vectors", ValueType::Int),
    ("recall_vector_model", ValueType::Text),
];

/// The words a choice key accepts.
pub const CHOICES: [(&str, &[&str]); 2] = [
    ("recall_tokenizer", &["unicode61", "trigram"]),
    ("recall_scope", &["session", "project"]),
];

pub const VALIDATION: [(&str, f64, f64); 9] = [
    ("idle_compact_tokens", 10000.0, 200000.0),
    ("idle_compact_ceiling", 20000.0, 500000.0),
    ("idle_compact_cache_ratio", 0.0, 1.0),
    ("idle_compact_wait", 30.0, 3600.0),
    ("recall_enabled", 0.0, 1.0),
    ("recall_prompts", 1.0, 20.0),
    ("recall_max_snippets", 1.0, 5.0),
    ("recall_max_chars", 500.0, 20000.0),
    ("recall_vectors", 0.0, 1.0),
];

/// True for a model name: letters, digits and . _ / - only, and not empty.
pub fn is_model_name(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'))
}

fn lookup<T: Copy>(table: &[(&str, T)], key: &str) -> Option<T> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

fn lookup_str(table: &[(&'static str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

pub fn load_config() -> Map<String, Value> {
    read_json_object(&state_dir().join("config.json")).unwrap_or_default()
}

pub fn load_calibrated() -> Map<String, Value> {
    read_json_object(&state_dir().join("calibrated_thresholds.json")).unwrap_or_default()
}

pub fn cwd_key() -> Option<String> {
    env::current_dir()
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

fn underscores_valid(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    chars.iter().enumerate().all(|(i, c)| {
        *c != '_'
            || (i > 0
                && chars.get(i + 1).is_some()
                && chars[i - 1].is_ascii_digit()
                && chars[i + 1].is_ascii_digit())
    })
}

fn python_number_text(text: &str) -> Option<String> {
    let trimmed = crate::pyint::py_strip(text);
    underscores_valid(trimmed).then(|| trimmed.replace('_', ""))
}

fn parse_int_text(text: &str) -> Option<i64> {
    python_number_text(text)?.parse::<i64>().ok()
}

fn parse_float_text(text: &str) -> Option<f64> {
    python_number_text(text)?.parse::<f64>().ok()
}

fn float_to_int(f: f64) -> Option<i64> {
    (f.is_finite() && f.abs() < 9.2e18).then_some(f as i64)
}

fn choice_of(key: &str, text: &str) -> Option<ConfigValue> {
    let (_, words) = CHOICES.iter().find(|(k, _)| *k == key)?;
    words
        .iter()
        .find(|word| **word == text)
        .map(|word| ConfigValue::Text(word))
}

fn cast_text(key: &str, ty: ValueType, text: &str) -> Option<ConfigValue> {
    match ty {
        ValueType::Int => parse_int_text(text).map(ConfigValue::Int),
        ValueType::Float => parse_float_text(text).map(ConfigValue::Float),
        ValueType::Choice => choice_of(key, text),
        ValueType::Text => None,
    }
}

fn cast_number(ty: ValueType, number: &serde_json::Number) -> Option<ConfigValue> {
    match ty {
        ValueType::Float => number.as_f64().map(ConfigValue::Float),
        ValueType::Choice | ValueType::Text => None,
        ValueType::Int => number
            .as_i64()
            .or_else(|| number.as_f64().and_then(float_to_int))
            .map(ConfigValue::Int),
    }
}

fn cast_json(key: &str, ty: ValueType, value: &Value) -> Option<ConfigValue> {
    match value {
        Value::Number(n) => cast_number(ty, n),
        Value::String(text) if ty == ValueType::Choice => choice_of(key, text),
        _ => None,
    }
}

fn in_range(key: &str, value: ConfigValue) -> bool {
    let Some((_, lo, hi)) = VALIDATION.iter().find(|(k, _, _)| *k == key) else {
        return true;
    };
    match value {
        ConfigValue::Int(i) => i >= *lo as i64 && i <= *hi as i64,
        ConfigValue::Float(f) => f >= *lo && f <= *hi,
        ConfigValue::Text(_) => true,
    }
}

fn clamp(key: &str, value: ConfigValue) -> ConfigValue {
    let Some((_, lo, hi)) = VALIDATION.iter().find(|(k, _, _)| *k == key) else {
        return value;
    };
    match value {
        ConfigValue::Int(i) => ConfigValue::Int(i.max(*lo as i64).min(*hi as i64)),
        ConfigValue::Float(f) => ConfigValue::Float(f.max(*lo).min(*hi)),
        ConfigValue::Text(_) => value,
    }
}

fn from_env(key: &str, ty: ValueType) -> Option<(ConfigValue, Source)> {
    let name = lookup_str(&ENV_MAP, key)?;
    let raw = env::var(name).ok()?;
    let value = cast_text(key, ty, &raw).filter(|value| in_range(key, *value))?;
    Some((value, Source::Env))
}

fn from_config_json(key: &str, ty: ValueType) -> Option<(ConfigValue, Source)> {
    let cfg = load_config();
    let value = cast_json(key, ty, cfg.get(key)?)?;
    in_range(key, value).then_some((value, Source::ConfigJson))
}

fn from_calibrated(key: &str, ty: ValueType) -> Option<(ConfigValue, Source)> {
    let project_key = lookup_str(&PROJECT_KEY_MAP, key)?;
    let calibrated = load_calibrated();
    let project = calibrated.get(&cwd_key()?)?.as_object()?;
    let value = cast_json(key, ty, project.get(project_key)?)?;
    Some((clamp(key, value), Source::Calibrated))
}

fn from_default(key: &str) -> Option<(ConfigValue, Source)> {
    lookup(&DEFAULTS, key).map(|v| (v, Source::Default))
}

/// The value for `key` and where it came from; `None` only for a key that has no type or default.
pub fn resolve(key: &str) -> Option<(ConfigValue, Source)> {
    let ty = lookup(&TYPES, key)?;
    from_env(key, ty)
        .or_else(|| from_config_json(key, ty))
        .or_else(|| from_calibrated(key, ty))
        .or_else(|| from_default(key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{with_home, write_state_file};

    fn calibrated_json(value: i64) -> String {
        let cwd = cwd_key().unwrap_or_default();
        serde_json::json!({ cwd: { "compact_threshold": value } }).to_string()
    }

    #[test]
    fn default_when_nothing_set() {
        with_home(|_| {
            assert_eq!(
                resolve("idle_compact_tokens"),
                Some((ConfigValue::Int(60000), Source::Default))
            );
            assert_eq!(
                resolve("idle_compact_cache_ratio"),
                Some((ConfigValue::Float(0.85), Source::Default))
            );
        });
    }

    #[test]
    fn unknown_key_is_none() {
        with_home(|_| assert_eq!(resolve("nope"), None));
    }

    #[test]
    fn env_beats_config_and_calibrated() {
        with_home(|_| {
            write_state_file("config.json", r#"{"idle_compact_tokens": 70000}"#);
            write_state_file("calibrated_thresholds.json", &calibrated_json(50000));
            env::set_var("IDLE_COMPACT_TOKENS", " 90_000 ");
            assert_eq!(
                resolve("idle_compact_tokens"),
                Some((ConfigValue::Int(90000), Source::Env))
            );
        });
    }

    #[test]
    fn config_beats_calibrated() {
        with_home(|_| {
            write_state_file("config.json", r#"{"idle_compact_tokens": 70000}"#);
            write_state_file("calibrated_thresholds.json", &calibrated_json(50000));
            assert_eq!(
                resolve("idle_compact_tokens"),
                Some((ConfigValue::Int(70000), Source::ConfigJson))
            );
        });
    }

    #[test]
    fn calibrated_beats_default_and_is_clamped() {
        with_home(|_| {
            write_state_file("calibrated_thresholds.json", &calibrated_json(50000));
            assert_eq!(
                resolve("idle_compact_tokens"),
                Some((ConfigValue::Int(50000), Source::Calibrated))
            );
            write_state_file("calibrated_thresholds.json", &calibrated_json(5));
            assert_eq!(
                resolve("idle_compact_tokens"),
                Some((ConfigValue::Int(10000), Source::Calibrated))
            );
            write_state_file("calibrated_thresholds.json", &calibrated_json(900000));
            assert_eq!(
                resolve("idle_compact_tokens"),
                Some((ConfigValue::Int(200000), Source::Calibrated))
            );
        });
    }

    #[test]
    fn bad_env_falls_through_to_config() {
        with_home(|_| {
            write_state_file("config.json", r#"{"idle_compact_wait": 99}"#);
            env::set_var("IDLE_COMPACT_WAIT", "soon");
            assert_eq!(
                resolve("idle_compact_wait"),
                Some((ConfigValue::Int(99), Source::ConfigJson))
            );
        });
    }

    #[test]
    fn bad_config_json_and_wrong_types_fall_back() {
        with_home(|_| {
            write_state_file("config.json", "{not json");
            assert_eq!(
                resolve("idle_compact_wait").map(|r| r.1),
                Some(Source::Default)
            );
            write_state_file(
                "config.json",
                r#"{"idle_compact_wait": [1], "idle_compact_tokens": null}"#,
            );
            assert_eq!(
                resolve("idle_compact_wait").map(|r| r.1),
                Some(Source::Default)
            );
            assert_eq!(
                resolve("idle_compact_tokens").map(|r| r.1),
                Some(Source::Default)
            );
            write_state_file("config.json", "[1,2]");
            assert_eq!(
                resolve("idle_compact_wait").map(|r| r.1),
                Some(Source::Default)
            );
        });
    }

    #[test]
    fn config_values_of_the_wrong_type_or_out_of_range_are_skipped() {
        let bad = [
            "true",
            "false",
            "0",
            "-5",
            "\"70000\"",
            "5000",
            "99999999",
            "[1]",
        ];
        for raw in bad {
            with_home(|_| {
                write_state_file(
                    "config.json",
                    &format!(r#"{{"idle_compact_tokens": {raw}}}"#),
                );
                assert_eq!(
                    resolve("idle_compact_tokens"),
                    Some((ConfigValue::Int(60000), Source::Default)),
                    "{raw}"
                );
            });
        }
    }

    #[test]
    fn a_bad_config_value_falls_to_calibrated() {
        with_home(|_| {
            write_state_file("config.json", r#"{"idle_compact_tokens": true}"#);
            write_state_file("calibrated_thresholds.json", &calibrated_json(50000));
            assert_eq!(
                resolve("idle_compact_tokens"),
                Some((ConfigValue::Int(50000), Source::Calibrated))
            );
        });
    }

    #[test]
    fn float_key_must_be_a_number_inside_zero_to_one() {
        for raw in ["true", "1.5", "-0.1", "\"0.5\""] {
            with_home(|_| {
                write_state_file(
                    "config.json",
                    &format!(r#"{{"idle_compact_cache_ratio": {raw}}}"#),
                );
                assert_eq!(
                    resolve("idle_compact_cache_ratio"),
                    Some((ConfigValue::Float(0.85), Source::Default)),
                    "{raw}"
                );
            });
        }
    }

    #[test]
    fn config_float_truncates_for_int_keys() {
        with_home(|_| {
            write_state_file("config.json", r#"{"idle_compact_tokens": 65000.9}"#);
            assert_eq!(
                resolve("idle_compact_tokens"),
                Some((ConfigValue::Int(65000), Source::ConfigJson))
            );
        });
    }

    #[test]
    fn python_style_number_text() {
        assert_eq!(parse_int_text("1_000"), Some(1000));
        assert_eq!(parse_int_text("1__0"), None);
        assert_eq!(parse_int_text("1.5"), None);
        assert_eq!(parse_float_text(" 0.5 "), Some(0.5));
    }
}
