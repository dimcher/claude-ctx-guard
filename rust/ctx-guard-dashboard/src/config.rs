use crate::bigint::BigInt;
use crate::jsonl::{options, LOG_LINE_DEPTH};
use crate::num::Num;
use crate::output::{restore_surrogates, CONFIG_DUMP_DEPTH};
use crate::pytext::{crt_error, os_error, os_error_two, parse_number};
use crate::Crash;
use ctx_guard_common::pyjson::{indented_chunks, parse_with, ParseError, Value};
use std::collections::hash_map::RandomState;
use std::fs::{self, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// One setting of `hooks/ctx_guard_config.py`.
pub struct Setting {
    pub name: &'static str,
    env: &'static str,
    is_float: bool,
    default: Fixed,
    min: Fixed,
    max: Fixed,
    calibrated: Option<&'static str>,
}

/// A number written in `ctx_guard_config.py`.
#[derive(Clone, Copy)]
enum Fixed {
    Int(i64),
    Float(f64),
}

impl Fixed {
    fn num(self) -> Num {
        match self {
            Fixed::Int(n) => Num::small(n),
            Fixed::Float(f) => Num::Float(f),
        }
    }

    fn value(self) -> Value {
        self.num().to_value()
    }
}

pub const SETTINGS: [Setting; 4] = [
    Setting {
        name: "idle_compact_tokens",
        env: "IDLE_COMPACT_TOKENS",
        is_float: false,
        default: Fixed::Int(60000),
        min: Fixed::Int(10000),
        max: Fixed::Int(200000),
        calibrated: Some("compact_threshold"),
    },
    Setting {
        name: "idle_compact_ceiling",
        env: "IDLE_COMPACT_CEILING",
        is_float: false,
        default: Fixed::Int(120000),
        min: Fixed::Int(20000),
        max: Fixed::Int(500000),
        calibrated: Some("ceiling"),
    },
    Setting {
        name: "idle_compact_cache_ratio",
        env: "IDLE_COMPACT_CACHE_RATIO",
        is_float: true,
        default: Fixed::Float(0.85),
        min: Fixed::Float(0.0),
        max: Fixed::Float(1.0),
        calibrated: None,
    },
    Setting {
        name: "idle_compact_wait",
        env: "IDLE_COMPACT_WAIT",
        is_float: false,
        default: Fixed::Int(300),
        min: Fixed::Int(30),
        max: Fixed::Int(3600),
        calibrated: None,
    },
];

const PRESETS: [(&str, [Fixed; 4]); 3] = [
    (
        "conservative",
        [
            Fixed::Int(80000),
            Fixed::Int(150000),
            Fixed::Float(0.9),
            Fixed::Int(600),
        ],
    ),
    (
        "balanced",
        [
            Fixed::Int(60000),
            Fixed::Int(120000),
            Fixed::Float(0.85),
            Fixed::Int(300),
        ],
    ),
    (
        "aggressive",
        [
            Fixed::Int(40000),
            Fixed::Int(80000),
            Fixed::Float(0.75),
            Fixed::Int(120),
        ],
    ),
];

pub fn setting(name: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|s| s.name == name)
}

/// Where the config module reads from: `~/.claude/context-guard`, as `expanduser` spells it.
pub struct Paths {
    pub dir: PathBuf,
    pub config: PathBuf,
    calibrated: PathBuf,
}

impl Paths {
    pub fn new(home: &Path) -> Paths {
        let home = home.to_string_lossy();
        let dir = PathBuf::from(format!(
            "{}/.claude/context-guard",
            home.trim_end_matches('/')
        ));
        Paths {
            config: dir.join("config.json"),
            calibrated: dir.join("calibrated_thresholds.json"),
            dir,
        }
    }
}

/// `json.load` of a settings file: `{}` for anything unreadable, `Err` with the message of the
/// `RecursionError` Python raises for nesting too deep.
fn load_object(path: &Path) -> Result<Vec<(String, Value)>, String> {
    let Ok(raw) = fs::read(path) else {
        return Ok(Vec::new());
    };
    let Ok(text) = String::from_utf8(raw) else {
        return Ok(Vec::new());
    };
    match parse_with(&text, options(LOG_LINE_DEPTH, false)) {
        Ok(parsed) => match parsed.value {
            Value::Dict(pairs) => Ok(pairs),
            _ => Ok(Vec::new()),
        },
        Err(ParseError::Syntax(_)) => Ok(Vec::new()),
        Err(ParseError::Depth(message)) => Err(message),
    }
}

fn unreadable(path: &Path) -> String {
    format!(
        "{} is not valid JSON, so nothing was saved. Fix or delete that file and try again.",
        path.display()
    )
}

/// The settings to edit and save again: `{}` for a missing or blank file, `Err` for a broken one, which
/// saving would wipe.
fn load_object_to_change(path: &Path) -> Result<Vec<(String, Value)>, String> {
    let raw = match fs::read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other.map_err(|_| unreadable(path))?,
    };
    let text = String::from_utf8(raw).map_err(|_| unreadable(path))?;
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    match parse_with(&text, options(LOG_LINE_DEPTH, false)) {
        Ok(parsed) => match parsed.value {
            Value::Dict(pairs) => Ok(pairs),
            _ => Err(unreadable(path)),
        },
        Err(ParseError::Syntax(_)) => Err(unreadable(path)),
        Err(ParseError::Depth(message)) => Err(message),
    }
}

fn lookup<'a>(pairs: &'a [(String, Value)], key: &str) -> Option<&'a Value> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// `json_number`: a JSON number cast to the setting's type; `None` for anything else.
fn json_number(setting: &Setting, raw: &Value) -> Option<Num> {
    let number = match raw {
        Value::Bool(_) => return None,
        other => Num::of(other)?,
    };
    match (setting.is_float, number) {
        (true, Num::Int(n)) => n.to_f64().map(Num::Float),
        (true, float) => Some(float),
        (false, Num::Float(f)) => BigInt::from_f64_trunc(f).map(Num::Int),
        (false, int) => Some(int),
    }
}

fn in_range(setting: &Setting, value: &Num) -> bool {
    value.ge(&setting.min.num()) && value.le(&setting.max.num())
}

fn clamp(setting: &Setting, value: Num) -> Num {
    let low = setting.min.num();
    let raised = if value.gt(&low) { value } else { low };
    let high = setting.max.num();
    if raised.lt(&high) {
        raised
    } else {
        high
    }
}

/// `from_env`: the ASCII environment value cast with `int()` or `float()`; `None` when out of range.
pub fn from_env(setting: &Setting) -> Option<Num> {
    let raw = std::env::var_os(setting.env)?;
    let text = raw.to_str().filter(|text| text.is_ascii())?;
    parse_number(text, setting.is_float).filter(|value| in_range(setting, value))
}

/// `from_config_json`; `Err` where reading config.json raises.
pub fn from_config_json(paths: &Paths, setting: &Setting) -> Result<Option<Num>, String> {
    let config = load_object(&paths.config)?;
    let Some(raw) = lookup(&config, setting.name) else {
        return Ok(None);
    };
    Ok(json_number(setting, raw).filter(|value| in_range(setting, value)))
}

fn cwd_key() -> Result<String, Crash> {
    let cwd = std::env::current_dir().map_err(|_| Crash)?;
    Ok(cwd.to_string_lossy().into_owned())
}

fn from_calibrated(paths: &Paths, setting: &Setting) -> Result<Option<Num>, Crash> {
    let Some(calibrated_key) = setting.calibrated else {
        return Ok(None);
    };
    let calibrated = load_object(&paths.calibrated).map_err(|_| Crash)?;
    let project = lookup(&calibrated, &cwd_key()?);
    let Some(Value::Dict(project)) = project else {
        return Ok(None);
    };
    let Some(raw) = lookup(project, calibrated_key) else {
        return Ok(None);
    };
    Ok(json_number(setting, raw).map(|value| clamp(setting, value)))
}

/// `resolve(key)`: the value and the name of the source it came from.
fn resolve(paths: &Paths, setting: &Setting) -> Result<(Num, &'static str), Crash> {
    if let Some(value) = from_env(setting) {
        return Ok((value, "env"));
    }
    if let Some(value) = from_config_json(paths, setting).map_err(|_| Crash)? {
        return Ok((value, "config.json"));
    }
    if let Some(value) = from_calibrated(paths, setting)? {
        return Ok((value, "calibrated"));
    }
    Ok((setting.default.num(), "default"))
}

fn setting_view(paths: &Paths, setting: &Setting) -> Result<Value, Crash> {
    let (value, source) = resolve(paths, setting)?;
    Ok(Value::Dict(vec![
        ("value".to_string(), value.to_value()),
        ("source".to_string(), Value::Str(source.to_string())),
        ("default".to_string(), setting.default.value()),
        ("min".to_string(), setting.min.value()),
        ("max".to_string(), setting.max.value()),
    ]))
}

fn presets() -> Value {
    let preset = |values: &[Fixed; 4]| {
        Value::Dict(
            SETTINGS
                .iter()
                .zip(values)
                .map(|(s, v)| (s.name.to_string(), v.value()))
                .collect(),
        )
    };
    Value::Dict(
        PRESETS
            .iter()
            .map(|(name, values)| (name.to_string(), preset(values)))
            .collect(),
    )
}

/// The body of `GET /api/config`.
pub fn config_view(paths: &Paths) -> Result<Value, Crash> {
    let mut config = Vec::new();
    for setting in &SETTINGS {
        config.push((setting.name.to_string(), setting_view(paths, setting)?));
    }
    Ok(Value::Dict(vec![
        ("config".to_string(), Value::Dict(config)),
        ("presets".to_string(), presets()),
        (
            "config_path".to_string(),
            Value::Str(paths.config.to_string_lossy().into_owned()),
        ),
    ]))
}

/// `_is_number`: an int or float that is finite as a float; a bool is not one.
fn finite_number(raw: &Value) -> Option<Num> {
    match raw {
        Value::Bool(_) => None,
        other => match Num::of(other)? {
            Num::Int(n) => n.to_f64().map(|_| Num::Int(n)),
            Num::Float(f) => f.is_finite().then_some(Num::Float(f)),
        },
    }
}

fn cast(setting: &Setting, number: Num) -> Result<Num, String> {
    match (setting.is_float, number) {
        (true, Num::Int(n)) => n
            .to_f64()
            .map(Num::Float)
            .ok_or_else(|| format!("{}: invalid value", setting.name)),
        (false, Num::Float(f)) => BigInt::from_f64_trunc(f)
            .map(Num::Int)
            .ok_or_else(|| format!("{}: invalid value", setting.name)),
        (_, number) => Ok(number),
    }
}

/// `_validate_config_value` for one posted key.
fn validate(key: &str, raw: &Value) -> Result<Num, String> {
    let Some(setting) = setting(key) else {
        return Err(format!("Unknown config key: {key}"));
    };
    let Some(number) = finite_number(raw) else {
        return Err(format!("{key}: expected number, got {}", raw.python_type()));
    };
    let value = cast(setting, number)?;
    let (min, max) = (setting.min.num(), setting.max.num());
    if value.lt(&min) {
        return Err(format!(
            "{key}: {} below minimum {}",
            value.text(),
            min.text()
        ));
    }
    if value.gt(&max) {
        return Err(format!(
            "{key}: {} above maximum {}",
            value.text(),
            max.text()
        ));
    }
    Ok(value)
}

/// `_validate_config_updates`: the cast values, or every error found.
pub fn validate_updates(data: &[(String, Value)]) -> Result<Vec<(String, Value)>, Vec<String>> {
    let mut validated = Vec::new();
    let mut errors = Vec::new();
    for (key, raw) in data {
        match validate(key, raw) {
            Ok(value) => validated.push((key.clone(), value.to_value())),
            Err(error) => errors.push(error),
        }
    }
    if errors.is_empty() {
        Ok(validated)
    } else {
        Err(errors)
    }
}

fn merge(existing: &mut Vec<(String, Value)>, updates: Vec<(String, Value)>) {
    for (key, value) in updates {
        match existing.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => existing.push((key, value)),
        }
    }
}

/// `update_config`: merge the updates into config.json; `Err` holds `str(exception)`.
pub fn update_config(paths: &Paths, updates: Vec<(String, Value)>) -> Result<(), String> {
    let mut existing = load_object_to_change(&paths.config)?;
    merge(&mut existing, updates);
    save_config(paths, &Value::Dict(existing))
}

fn save_config(paths: &Paths, config: &Value) -> Result<(), String> {
    makedirs(&paths.dir).map_err(|(error, path)| os_error(&error, &path))?;
    let (mut file, tmp) = mkstemp(&paths.dir)?;
    let written = write_config(&mut file, config);
    drop(file);
    let finished = written.and_then(|_| {
        fs::rename(&tmp, &paths.config).map_err(|e| os_error_two(&e, &tmp, &paths.config))
    });
    if finished.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    finished
}

fn write_config(file: &mut fs::File, config: &Value) -> Result<(), String> {
    let chunks = indented_chunks(config, "  ", true, CONFIG_DUMP_DEPTH);
    if chunks.too_deep {
        return Err("maximum recursion depth exceeded".to_string());
    }
    let text = restore_surrogates(&chunks.pieces.concat()) + "\n";
    file.write_all(text.as_bytes()).map_err(|e| e.to_string())
}

const TEMP_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
const TMP_MAX: usize = 10000;

fn temp_name() -> String {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(ctx_guard_common::now_millis());
    let mut bits = hasher.finish();
    let letters: String = (0..8)
        .map(|_| {
            let c = TEMP_CHARS[(bits % TEMP_CHARS.len() as u64) as usize] as char;
            bits /= TEMP_CHARS.len() as u64;
            c
        })
        .collect();
    format!("tmp{letters}.tmp")
}

/// `tempfile.mkstemp(dir=dir, suffix=".tmp")`.
fn mkstemp(dir: &Path) -> Result<(fs::File, PathBuf), String> {
    let mut last = String::new();
    for _ in 0..TMP_MAX {
        let path = dir.join(temp_name());
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        match private_no_follow(&mut options).open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(error) if name_taken(&error, dir) => {
                last = crt_error(&error, &path);
            }
            Err(error) => return Err(crt_error(&error, &path)),
        }
    }
    Err(last)
}

#[cfg(unix)]
fn private_no_follow(options: &mut OpenOptions) -> &mut OpenOptions {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600).custom_flags(libc::O_NOFOLLOW)
}

#[cfg(windows)]
fn private_no_follow(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

#[cfg(unix)]
fn name_taken(error: &io::Error, _dir: &Path) -> bool {
    error.kind() == io::ErrorKind::AlreadyExists
}

/// On Windows `mkstemp` also tries the next name on a `PermissionError` in a folder it can write
/// to, which is what Windows reports when a folder already has the name. `os.access(dir, W_OK)`
/// is always true for a folder on Windows, so only being a folder counts.
#[cfg(windows)]
fn name_taken(error: &io::Error, dir: &Path) -> bool {
    let denied = error
        .raw_os_error()
        .is_some_and(ctx_guard_common::winerror::is_permission_error);
    error.kind() == io::ErrorKind::AlreadyExists || (denied && dir.is_dir())
}

#[cfg(windows)]
fn split_path(path: &str) -> (String, &str) {
    ctx_guard_common::ntpath::split(path)
}

#[cfg(unix)]
fn split_path(path: &str) -> (String, &str) {
    let (head, tail) = posix_split(path);
    (head.to_string(), tail)
}

#[cfg(any(unix, test))]
fn posix_split(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(at) => {
            let head = &path[..at + 1];
            let trimmed = head.trim_end_matches('/');
            (
                if trimmed.is_empty() { head } else { trimmed },
                &path[at + 1..],
            )
        }
        None => ("", path),
    }
}

fn is_dir(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_dir())
}

/// The split `os.makedirs` starts from: a trailing separator is split once more.
fn makedirs_split(text: &str) -> (String, String) {
    let (head, tail) = split_path(text);
    if !tail.is_empty() {
        return (head, tail.to_string());
    }
    let (upper, last) = split_path(&head);
    let last = last.to_string();
    (upper, last)
}

/// `os.makedirs(path, exist_ok=True)`; the error comes with the path it was raised on.
fn makedirs(path: &Path) -> Result<(), (io::Error, PathBuf)> {
    let text = path.to_string_lossy().into_owned();
    let (head, tail) = makedirs_split(&text);
    if !head.is_empty() && !tail.is_empty() && fs::metadata(&head).is_err() {
        match makedirs(Path::new(&head)) {
            Err((error, _)) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(failure) => return Err(failure),
            Ok(()) => {}
        }
        if tail == "." {
            return Ok(());
        }
    }
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(_) if is_dir(path) => Ok(()),
        Err(error) => Err((error, path.to_path_buf())),
    }
}

/// `configured_thresholds`: the threshold and ceiling the user set by env var or config.json.
/// Any error leaves both out, as Python's `except Exception` does.
pub fn configured_thresholds(paths: &Paths, module_present: bool) -> Vec<(&'static str, Num)> {
    if !module_present {
        return Vec::new();
    }
    let mut found = Vec::new();
    for (name, key) in [
        ("threshold", "idle_compact_tokens"),
        ("ceiling", "idle_compact_ceiling"),
    ] {
        match setting(key).map(|s| user_set(paths, s)) {
            Some(Ok(Some(value))) => found.push((name, value)),
            Some(Ok(None)) => {}
            _ => return Vec::new(),
        }
    }
    found
        .into_iter()
        .filter(|(_, value)| value.to_value().truthy())
        .collect()
}

fn user_set(paths: &Paths, setting: &Setting) -> Result<Option<Num>, String> {
    if let Some(value) = from_env(setting) {
        return Ok(Some(value));
    }
    from_config_json(paths, setting)
}

#[cfg(test)]
mod tests {
    use super::{posix_split, validate, validate_updates};
    use ctx_guard_common::pyjson::Value;

    #[test]
    fn reports_values_like_python() {
        let low = validate("idle_compact_tokens", &Value::Float(5000.7));
        assert_eq!(
            low.err().unwrap(),
            "idle_compact_tokens: 5000 below minimum 10000"
        );
        let high = validate("idle_compact_cache_ratio", &Value::Int("2".into()));
        assert_eq!(
            high.err().unwrap(),
            "idle_compact_cache_ratio: 2.0 above maximum 1.0"
        );
        let wrong = validate("idle_compact_wait", &Value::Bool(true));
        assert_eq!(
            wrong.err().unwrap(),
            "idle_compact_wait: expected number, got bool"
        );
        let huge = validate("idle_compact_wait", &Value::Int("1".repeat(400)));
        assert_eq!(
            huge.err().unwrap(),
            "idle_compact_wait: expected number, got int"
        );
    }

    #[test]
    fn joins_every_error() {
        let data = vec![
            ("nope".to_string(), Value::Null),
            ("idle_compact_wait".to_string(), Value::Int("60".into())),
        ];
        assert_eq!(
            validate_updates(&data).err().unwrap(),
            vec!["Unknown config key: nope"]
        );
    }

    #[test]
    fn splits_paths_like_os_path() {
        assert_eq!(posix_split("/a/b"), ("/a", "b"));
        assert_eq!(posix_split("/a"), ("/", "a"));
        assert_eq!(posix_split("a"), ("", "a"));
        assert_eq!(posix_split("/a//b/"), ("/a//b", ""));
    }
}
