use crate::py::{dict, text};
use ctx_guard_common::now_secs;
use ctx_guard_common::pyfmt::fixed;
use ctx_guard_common::pyjson::Value;
#[cfg(any(unix, test))]
use ctx_guard_common::surrogates::placeholder;
use std::fs;
use std::path::Path;

const STALE_SECONDS: f64 = 600.0;

pub enum Freshness {
    Age(f64),
    Unreadable,
}

pub struct Signal {
    pub source: String,
    pub freshness: Freshness,
}

impl Signal {
    pub fn age_human(&self) -> Option<String> {
        match self.freshness {
            Freshness::Age(age) if age < 3600.0 => Some(format!("{}m", fixed(age / 60.0, 0))),
            Freshness::Age(age) => Some(format!("{}h", fixed(age / 3600.0, 1))),
            Freshness::Unreadable => None,
        }
    }

    pub fn is_stale(&self) -> bool {
        matches!(self.freshness, Freshness::Age(age) if age > STALE_SECONDS)
    }

    pub fn value(&self) -> Value {
        match self.freshness {
            Freshness::Age(age) => dict(vec![
                ("age_seconds", Value::Float(age.round_ties_even())),
                ("age_human", text(&self.age_human().unwrap_or_default())),
                ("stale", Value::Bool(self.is_stale())),
            ]),
            Freshness::Unreadable => dict(vec![("error", text("unreadable"))]),
        }
    }
}

/// A file name as `os.listdir` decodes it: UTF-8, with each byte that is not part of valid
/// UTF-8 kept as a lone surrogate (`surrogateescape`).
#[cfg(any(unix, test))]
pub fn decode_name(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut rest = bytes;
    loop {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                out.push_str(valid);
                return out;
            }
            Err(error) => {
                let (valid, after) = rest.split_at(error.valid_up_to());
                out.push_str(std::str::from_utf8(valid).unwrap_or_default());
                let bad = error.error_len().unwrap_or(after.len());
                after[..bad]
                    .iter()
                    .for_each(|b| out.push(placeholder(0xDC00 + *b as u32)));
                rest = &after[bad..];
            }
        }
    }
}

#[cfg(unix)]
fn name_text(name: &std::ffi::OsStr) -> String {
    use std::os::unix::ffi::OsStrExt;
    decode_name(name.as_bytes())
}

#[cfg(not(unix))]
fn name_text(name: &std::ffi::OsStr) -> String {
    name.to_string_lossy().into_owned()
}

/// `os.path.getmtime`: seconds and nanoseconds as CPython turns them into a float.
#[cfg(unix)]
fn mtime(path: &Path) -> Option<f64> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(path).ok()?;
    Some(meta.mtime() as f64 + meta.mtime_nsec() as f64 * 1e-9)
}

#[cfg(not(unix))]
fn mtime(path: &Path) -> Option<f64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(after) => Some(after.as_secs_f64()),
        Err(before) => Some(-before.duration().as_secs_f64()),
    }
}

fn freshness(path: &Path) -> Freshness {
    match mtime(path) {
        Some(mtime) => Freshness::Age(now_secs() - mtime),
        None => Freshness::Unreadable,
    }
}

fn record(signals: &mut Vec<Signal>, signal: Signal) {
    match signals.iter_mut().find(|s| s.source == signal.source) {
        Some(existing) => existing.freshness = signal.freshness,
        None => signals.push(signal),
    }
}

fn names(dir: &Path) -> Option<Vec<std::ffi::OsString>> {
    fs::read_dir(dir)
        .ok()?
        .map(|entry| entry.ok().map(|e| e.file_name()))
        .collect()
}

/// Freshness of each signal file, in directory order; a later file whose name gives the same
/// source replaces the earlier one in place.
pub fn signal_staleness(dir: &Path) -> Vec<Signal> {
    let mut signals = Vec::new();
    for name in names(dir).unwrap_or_default() {
        let fname = name_text(&name);
        if !fname.ends_with(".json") {
            continue;
        }
        let signal = Signal {
            source: fname.replace(".json", ""),
            freshness: freshness(&dir.join(&name)),
        };
        record(&mut signals, signal);
    }
    signals
}

pub fn staleness_value(signals: &[Signal]) -> Value {
    Value::Dict(
        signals
            .iter()
            .map(|s| (s.source.clone(), s.value()))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ctx_guard_common::surrogates::held_code;

    #[test]
    fn undecodable_bytes_become_lone_surrogates() {
        let name = decode_name(b"a\xffb\xe2\x82");
        let codes: Vec<u32> = name
            .chars()
            .map(|c| held_code(c).unwrap_or(c as u32))
            .collect();
        assert_eq!(codes, vec![0x61, 0xDCFF, 0x62, 0xDCE2, 0xDC82]);
    }

    #[test]
    fn ages_show_minutes_below_an_hour_and_hours_above() {
        let signal = |age| Signal {
            source: String::new(),
            freshness: Freshness::Age(age),
        };
        assert_eq!(signal(1810.0).age_human().unwrap(), "30m");
        assert_eq!(signal(-10.0).age_human().unwrap(), "-0m");
        assert_eq!(signal(172_872.0).age_human().unwrap(), "48.0h");
        assert!(signal(601.0).is_stale());
        assert!(!signal(600.0).is_stale());
    }
}
