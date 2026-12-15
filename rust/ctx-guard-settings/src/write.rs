use crate::failure::Failure;
use crate::pypath::{dirname, exists, is_dir, realpath, split};
use crate::surrogates::Surrogates;
use ctx_guard_common::pyjson::{indented_chunks, Value};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

/// Containers `json.dump` can nest from `write_settings` before Python's recursion limit.
pub const DUMP_MAX_DEPTH: usize = 993;

/// Writes through a temp file and a rename, so a crash never leaves a half-written settings.json.
/// A symlinked settings.json keeps its link: the real file is replaced.
pub fn write_settings(path: &str, settings: &Value, surrogates: Surrogates) -> Result<(), Failure> {
    let target = realpath(path);
    let directory = dirname(&target);
    makedirs(&directory)?;
    let mode = existing_mode(&target);
    let (temp_path, file) = make_temp(&directory)?;
    let written = write_json(file, settings, surrogates)
        .and_then(|()| set_mode(&temp_path, mode))
        .and_then(|()| replace(&temp_path, &target));
    if written.is_err() && exists(&temp_path) {
        let _ = fs::remove_file(&temp_path);
    }
    written
}

fn existing_mode(target: &str) -> u32 {
    fs::metadata(target).map_or(0o644, |meta| meta.permissions().mode() & 0o777)
}

/// `os.makedirs(name, exist_ok=True)`.
fn makedirs(name: &str) -> Result<(), Failure> {
    let (head, tail) = makedirs_split(name);
    if !head.is_empty() && !tail.is_empty() && !exists(&head) {
        make_parent(&head)?;
        if tail == "." {
            return Ok(());
        }
    }
    match fs::create_dir(name) {
        Ok(()) => Ok(()),
        Err(_) if is_dir(name) => Ok(()),
        Err(error) => Err(Failure::os(&error, name)),
    }
}

fn makedirs_split(name: &str) -> (String, String) {
    let (head, tail) = split(name);
    if !tail.is_empty() {
        return (head, tail.to_string());
    }
    let (upper, last) = split(&head);
    let last = last.to_string();
    (upper, last)
}

fn make_parent(head: &str) -> Result<(), Failure> {
    match makedirs(head) {
        Err(Failure::Raised {
            kind: "FileExistsError",
            ..
        }) => Ok(()),
        other => other,
    }
}

fn make_temp(directory: &str) -> Result<(String, File), Failure> {
    let mut attempt = 0u64;
    loop {
        let candidate = format!("{directory}/.settings.{}.tmp", temp_token(attempt));
        let opened = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&candidate);
        match opened {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && attempt < 10000 => {
                attempt += 1;
            }
            Err(error) => return Err(Failure::os(&error, &candidate)),
        }
    }
}

fn temp_token(attempt: u64) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    format!("{:x}{:x}{attempt:x}", std::process::id(), nanos)
}

fn write_json(mut file: File, settings: &Value, surrogates: Surrogates) -> Result<(), Failure> {
    let chunks = indented_chunks(settings, "  ", false, DUMP_MAX_DEPTH);
    let mut bytes = Vec::new();
    for piece in &chunks.pieces {
        check_encodable(piece, surrogates)?;
        bytes.extend_from_slice(platform_newlines(piece).as_bytes());
    }
    if chunks.too_deep {
        return Err(Failure::raised(
            "RecursionError",
            "maximum recursion depth exceeded",
        ));
    }
    bytes.extend_from_slice(platform_newlines("\n").as_bytes());
    file.write_all(&bytes)
        .and_then(|()| file.flush())
        .map_err(|error| Failure::os_bare(&error))
}

/// A text-mode write on Windows turns `\n` into `\r\n`.
fn platform_newlines(text: &str) -> String {
    if cfg!(windows) {
        text.replace('\n', "\r\n")
    } else {
        text.to_string()
    }
}

/// `UnicodeEncodeError` for a lone surrogate, placed within the chunk as `fp.write` saw it.
fn check_encodable(piece: &str, surrogates: Surrogates) -> Result<(), Failure> {
    let chars: Vec<char> = piece.chars().collect();
    let Some(start) = chars.iter().position(|c| surrogates.is_surrogate(*c)) else {
        return Ok(());
    };
    let run = chars[start..]
        .iter()
        .take_while(|c| surrogates.is_surrogate(**c))
        .count();
    Err(Failure::raised(
        "UnicodeEncodeError",
        encode_error_text(&chars, start, run, surrogates),
    ))
}

fn encode_error_text(chars: &[char], start: usize, run: usize, surrogates: Surrogates) -> String {
    if run == 1 {
        let code = surrogates.code_of(chars[start]).unwrap_or(0xD800);
        return format!(
            "'utf-8' codec can't encode character '\\u{code:04x}' in position {start}: surrogates not allowed"
        );
    }
    format!(
        "'utf-8' codec can't encode characters in position {start}-{}: surrogates not allowed",
        start + run - 1
    )
}

fn set_mode(path: &str, mode: u32) -> Result<(), Failure> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|error| Failure::os(&error, path))
}

fn replace(source: &str, target: &str) -> Result<(), Failure> {
    fs::rename(source, target).map_err(|error| Failure::os_pair(&error, source, target))
}

#[cfg(test)]
mod tests {
    use super::check_encodable;
    use crate::failure::Failure;
    use crate::surrogates::Surrogates;

    fn message(piece: &str) -> String {
        let surrogates = Surrogates {
            base: Some(0xF0000),
        };
        match check_encodable(piece, surrogates) {
            Err(Failure::Raised { message, .. }) => message,
            _ => String::new(),
        }
    }

    #[test]
    fn one_surrogate_is_named_and_a_run_is_given_as_a_range() {
        let one = format!("\"a{}\"", char::from_u32(0xF0000).unwrap());
        assert_eq!(
            message(&one),
            "'utf-8' codec can't encode character '\\ud800' in position 2: surrogates not allowed"
        );
        let two = format!("\"{0}{0}\"", char::from_u32(0xF07FF).unwrap());
        assert_eq!(
            message(&two),
            "'utf-8' codec can't encode characters in position 1-2: surrogates not allowed"
        );
    }
}
