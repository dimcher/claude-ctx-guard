use crate::failure::{crt_error_text, Failure};
use crate::pypath::exists;
use crate::surrogates::{free_window, Surrogates};
use ctx_guard_common::pyjson::{
    parse_with, ParseError, ParseOptions, Parsed, Value, PY_INT_MAX_STR_DIGITS,
};
use std::str::Utf8Error;

pub struct Loaded {
    pub settings: Value,
    pub surrogates: Surrogates,
}

fn no_settings() -> Loaded {
    Loaded {
        settings: Value::Dict(Vec::new()),
        surrogates: Surrogates::default(),
    }
}

/// `utf-8-sig`: some Windows editors start the file with a byte order mark.
fn without_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)
}

/// `load_settings`: a missing or blank file is `{}`; anything else that is not a JSON object is `Unreadable`.
/// `extra` holds the other texts that end up in the output, so a surrogate stand-in avoids them.
pub fn load_settings(path: &str, extra: &[&str]) -> Result<Loaded, Failure> {
    if !exists(path) {
        return Ok(no_settings());
    }
    let unreadable = |detail: String| Failure::Unreadable(format!("{path}: {detail}"));
    let bytes = std::fs::read(path).map_err(|error| unreadable(crt_error_text(&error, path)))?;
    let bytes = without_bom(&bytes);
    let text =
        std::str::from_utf8(bytes).map_err(|error| unreadable(decode_error(bytes, &error)))?;
    if text.trim().is_empty() {
        return Ok(no_settings());
    }
    let loaded = parse_settings(&universal_newlines(text), extra).map_err(|error| match error {
        ParseError::Syntax(message) => unreadable(message),
        ParseError::Depth(message) => Failure::raised("RecursionError", message),
    })?;
    if !matches!(loaded.settings, Value::Dict(_)) {
        return Err(unreadable("top level is not an object".to_string()));
    }
    Ok(loaded)
}

fn options(surrogate_base: Option<u32>) -> ParseOptions {
    ParseOptions {
        surrogate_base,
        int_max_str_digits: Some(PY_INT_MAX_STR_DIGITS),
        ..ParseOptions::default()
    }
}

fn parse_settings(text: &str, extra: &[&str]) -> Result<Loaded, ParseError> {
    let Parsed {
        value,
        lone_surrogates,
    } = parse_with(text, options(None))?;
    if lone_surrogates == 0 {
        return Ok(Loaded {
            settings: value,
            surrogates: Surrogates::default(),
        });
    }
    let base = free_window(&value, extra);
    let reparsed = parse_with(text, options(base))?;
    Ok(Loaded {
        settings: reparsed.value,
        surrogates: Surrogates { base },
    })
}

/// Text-mode reads turn `\r\n` and a lone `\r` into `\n`.
fn universal_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// `str(UnicodeDecodeError)` for the first bad byte run, as Python's UTF-8 decoder reports it.
fn decode_error(bytes: &[u8], error: &Utf8Error) -> String {
    let start = error.valid_up_to();
    let (end, reason) = match error.error_len() {
        None => (bytes.len(), "unexpected end of data"),
        Some(length) if is_start_byte(bytes[start]) => {
            (start + length, "invalid continuation byte")
        }
        Some(length) => (start + length, "invalid start byte"),
    };
    if end - start == 1 {
        format!(
            "'utf-8' codec can't decode byte 0x{:02x} in position {start}: {reason}",
            bytes[start]
        )
    } else {
        format!(
            "'utf-8' codec can't decode bytes in position {start}-{}: {reason}",
            end - 1
        )
    }
}

fn is_start_byte(byte: u8) -> bool {
    (0xC2..=0xF4).contains(&byte)
}

#[cfg(test)]
mod tests {
    use super::decode_error;

    fn error_for(bytes: &[u8]) -> String {
        let error = std::str::from_utf8(bytes).unwrap_err();
        decode_error(bytes, &error)
    }

    #[test]
    fn decode_errors_read_like_python() {
        assert_eq!(
            error_for(b"ab\xff"),
            "'utf-8' codec can't decode byte 0xff in position 2: invalid start byte"
        );
        assert_eq!(
            error_for(b"\xe2\x82\""),
            "'utf-8' codec can't decode bytes in position 0-1: invalid continuation byte"
        );
        assert_eq!(
            error_for(b"x\xe2\x82"),
            "'utf-8' codec can't decode bytes in position 1-2: unexpected end of data"
        );
        assert_eq!(
            error_for(b"\xed\xa0\x80"),
            "'utf-8' codec can't decode byte 0xed in position 0: invalid continuation byte"
        );
    }
}
