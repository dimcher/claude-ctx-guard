use crate::surrogates::{restore_surrogates, SURROGATE_BASE};
use crate::Crash;
use ctx_guard_common::pyerror::{errno_text2, traceback_line};
use ctx_guard_common::pyjson::{
    indented_chunks, parse_with, ParseError, ParseOptions, Value, PY_INT_MAX_STR_DIGITS,
};
use std::collections::hash_map::RandomState;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// A config dict in Python's insertion order.
pub type Dict = Vec<(String, Value)>;

/// How deep the `set` and `preset` paths may nest before `json.dump` raises `RecursionError`.
pub const DUMP_DEPTH: usize = 994;
/// The wizard calls the same commands one frame deeper, so one level less fits.
pub const WIZARD_DUMP_DEPTH: usize = 993;

const TEMP_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
const TEMP_ATTEMPTS: usize = 10000;

/// `os.path.expanduser("~/.claude/context-guard")`: `HOME` with its trailing `/` dropped.
#[cfg(unix)]
pub fn state_dir() -> String {
    let home = ctx_guard_common::home();
    let home = home.to_string_lossy();
    format!("{}/.claude/context-guard", home.trim_end_matches('/'))
}

/// `os.path.expanduser("~/.claude/context-guard")` on Windows, which keeps the home as it is.
#[cfg(windows)]
pub fn state_dir() -> String {
    ctx_guard_common::home_path(".claude/context-guard")
        .to_string_lossy()
        .into_owned()
}

/// `os.path.join(dir, name)`: Windows Python joins with a backslash.
fn join(dir: &str, name: &str) -> String {
    format!("{dir}{}{name}", std::path::MAIN_SEPARATOR)
}

pub fn config_path() -> String {
    join(&state_dir(), "config.json")
}

pub fn calibrated_path() -> String {
    join(&state_dir(), "calibrated_thresholds.json")
}

fn parse_options() -> ParseOptions {
    ParseOptions {
        surrogate_base: Some(SURROGATE_BASE),
        int_max_str_digits: Some(PY_INT_MAX_STR_DIGITS),
        max_depth: None,
        reject_constants: false,
    }
}

/// `json.load` of a dict file: `{}` on a read error, bad JSON or a non-dict; deep nesting crashes.
pub fn load_dict(path: &str) -> Result<Dict, Crash> {
    let Some(text) = fs::read(path).ok().and_then(|b| String::from_utf8(b).ok()) else {
        return Ok(Vec::new());
    };
    match parse_with(&text, parse_options()) {
        Ok(parsed) => Ok(match parsed.value {
            Value::Dict(pairs) => pairs,
            _ => Vec::new(),
        }),
        Err(ParseError::Depth(message)) => Err(Crash(format!("RecursionError: {message}"))),
        Err(ParseError::Syntax(_)) => Ok(Vec::new()),
    }
}

pub fn load_config() -> Result<Dict, Crash> {
    load_dict(&config_path())
}

/// Why the settings cannot be edited: Python's own crash, or a broken config.json that saving would wipe.
pub enum Refusal {
    Crash(Crash),
    Unreadable(String),
}

fn unreadable(path: &str) -> Refusal {
    Refusal::Unreadable(format!(
        "{path} is not valid JSON, so nothing was saved. Fix or delete that file and try again."
    ))
}

/// The settings to edit and save again: `{}` for a missing or blank file, a refusal for a broken one.
pub fn load_config_to_change() -> Result<Dict, Refusal> {
    let path = config_path();
    let bytes = match fs::read(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other.map_err(|_| unreadable(&path))?,
    };
    let text = String::from_utf8(bytes).map_err(|_| unreadable(&path))?;
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    match parse_with(&text, parse_options()) {
        Ok(parsed) => match parsed.value {
            Value::Dict(pairs) => Ok(pairs),
            _ => Err(unreadable(&path)),
        },
        Err(ParseError::Depth(message)) => {
            Err(Refusal::Crash(Crash(format!("RecursionError: {message}"))))
        }
        Err(ParseError::Syntax(_)) => Err(unreadable(&path)),
    }
}

pub fn get<'a>(dict: &'a Dict, key: &str) -> Option<&'a Value> {
    dict.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// `dict[key] = value`: an existing key keeps its place.
pub fn set(dict: &mut Dict, key: &str, value: Value) {
    match dict.iter_mut().find(|(k, _)| k == key) {
        Some(entry) => entry.1 = value,
        None => dict.push((key.to_string(), value)),
    }
}

pub fn remove(dict: &mut Dict, key: &str) {
    dict.retain(|(k, _)| k != key);
}

fn crash_on(path: &str) -> impl Fn(io::Error) -> Crash + '_ {
    move |error| Crash(traceback_line(&error, path))
}

/// `os.makedirs(path, exist_ok=True)`.
fn make_dirs(path: &str) -> Result<(), Crash> {
    match fs::create_dir_all(path) {
        Err(_) if Path::new(path).is_dir() => Ok(()),
        result => result.map_err(crash_on(path)),
    }
}

fn random_name() -> String {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(std::process::id() as u64);
    let mut seed = hasher.finish();
    (0..8)
        .map(|_| {
            let pick = (seed % TEMP_CHARS.len() as u64) as usize;
            seed /= TEMP_CHARS.len() as u64;
            TEMP_CHARS[pick] as char
        })
        .collect()
}

#[cfg(unix)]
fn create_options() -> OpenOptions {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW);
    options
}

#[cfg(not(unix))]
fn create_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    options
}

/// `tempfile.mkstemp(dir=dir, suffix=".tmp")`: a fresh `tmpXXXXXXXX.tmp`, private to the user.
fn make_temp(dir: &str) -> Result<(File, String), Crash> {
    for _ in 0..TEMP_ATTEMPTS {
        let path = join(dir, &format!("tmp{}.tmp", random_name()));
        match create_options().open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(crash_on(&path)(error)),
        }
    }
    Err(Crash(
        "FileExistsError: [Errno 17] No usable temporary file name found".into(),
    ))
}

/// The text `json.dump(cfg, f, indent=2)` plus `"\n"` writes, or the error it raises. Line ends are `\n` on every OS.
fn dumped_text(dict: &Dict, max_depth: usize) -> Result<String, Crash> {
    let chunks = indented_chunks(&Value::Dict(dict.clone()), "  ", true, max_depth);
    if chunks.too_deep {
        return Err(Crash(
            "RecursionError: maximum recursion depth exceeded".into(),
        ));
    }
    Ok(restore_surrogates(&chunks.pieces.concat()) + "\n")
}

fn write_and_replace(file: &mut File, temp: &str, target: &str, text: &str) -> Result<(), Crash> {
    file.write_all(text.as_bytes()).map_err(crash_on(temp))?;
    fs::rename(temp, target).map_err(|error| Crash(replace_error(&error, temp, target)))
}

fn replace_error(error: &io::Error, temp: &str, target: &str) -> String {
    format!(
        "{}: {}",
        ctx_guard_common::pyerror::class_name(error),
        errno_text2(error, temp, target)
    )
}

/// `save_config`: makedirs, mkstemp, dump, `os.replace`; the temp file goes on any failure.
pub fn save_config(dict: &Dict, max_depth: usize) -> Result<(), Crash> {
    let target = config_path();
    let dir = state_dir();
    make_dirs(&dir)?;
    let (mut file, temp) = make_temp(&dir)?;
    let result = dumped_text(dict, max_depth)
        .and_then(|text| write_and_replace(&mut file, &temp, &target, &text));
    drop(file);
    if result.is_err() {
        let _ = fs::remove_file(PathBuf::from(&temp));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{dumped_text, remove, set, Dict};
    use ctx_guard_common::pyjson::Value;

    #[test]
    fn writes_python_indent_two() {
        let mut dict: Dict = Vec::new();
        set(&mut dict, "b", Value::Int("1".into()));
        set(&mut dict, "a", Value::List(vec![Value::Float(0.5)]));
        set(&mut dict, "b", Value::Int("2".into()));
        assert_eq!(
            dumped_text(&dict, 994).ok().unwrap(),
            "{\n  \"b\": 2,\n  \"a\": [\n    0.5\n  ]\n}\n"
        );
        remove(&mut dict, "b");
        assert_eq!(
            dumped_text(&dict, 994).ok().unwrap(),
            "{\n  \"a\": [\n    0.5\n  ]\n}\n"
        );
        assert_eq!(dumped_text(&Vec::new(), 994).ok().unwrap(), "{}\n");
    }

    #[test]
    fn stops_where_python_runs_out_of_stack() {
        let mut inner = Value::Dict(Vec::new());
        for _ in 0..3 {
            inner = Value::Dict(vec![("a".into(), inner)]);
        }
        let dict: Dict = vec![("a".into(), inner)];
        assert!(dumped_text(&dict, 5).is_ok());
        assert!(dumped_text(&dict, 4).is_err());
    }
}
