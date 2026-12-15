use std::io;
use std::path::Path;

/// Which layer raised the error, since Windows Python words the two differently.
#[derive(Clone, Copy)]
pub enum Call {
    /// A Windows API call such as `os.mkdir` or `os.listdir`: `[WinError 183] ...`.
    System,
    /// A C runtime call such as `open()`: `[Errno 13] Permission denied`.
    Runtime,
}

/// `str(OSError)` for an error Python raised on one path.
#[cfg(unix)]
pub fn os_error_text(error: &io::Error, path: &Path, _call: Call) -> String {
    let Some(code) = error.raw_os_error() else {
        return error.to_string();
    };
    let full = error.to_string();
    let message = full
        .strip_suffix(&format!(" (os error {})", code))
        .unwrap_or(&full);
    format!("[Errno {}] {}: '{}'", code, message, path.display())
}

/// `str(OSError)` for an error Python raised on one path.
#[cfg(windows)]
pub fn os_error_text(error: &io::Error, path: &Path, call: Call) -> String {
    use crate::winerror::{crt_prefix, win_prefix};
    if error.raw_os_error().is_none() {
        return error.to_string();
    }
    let prefix = match call {
        Call::System => win_prefix(error),
        Call::Runtime => crt_prefix(error),
    };
    format!("{prefix}: {}", py_repr(&path.to_string_lossy()))
}

/// `repr(str)`: single quotes unless the text holds one and no double quote.
pub fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        push_repr_char(&mut out, c, quote);
    }
    out.push(quote);
    out
}

fn push_repr_char(out: &mut String, c: char, quote: char) {
    match c {
        '\\' => out.push_str("\\\\"),
        '\t' => out.push_str("\\t"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        c if c == quote => {
            out.push('\\');
            out.push(c);
        }
        c if is_printable(c) => out.push(c),
        c => out.push_str(&hex_escape(c as u32)),
    }
}

fn hex_escape(code: u32) -> String {
    match code {
        0..=0xff => format!("\\x{code:02x}"),
        0x100..=0xffff => format!("\\u{code:04x}"),
        _ => format!("\\U{code:08x}"),
    }
}

/// `str.isprintable` for the characters a path is likely to hold.
fn is_printable(c: char) -> bool {
    let code = c as u32;
    if code < 0x20 || (0x7f..=0xa0).contains(&code) {
        return false;
    }
    !matches!(
        code,
        0xad | 0x600..=0x605
            | 0x61c
            | 0x6dd
            | 0x70f
            | 0x1680
            | 0x180e
            | 0x2000..=0x200f
            | 0x2028..=0x202f
            | 0x205f..=0x2064
            | 0x2066..=0x206f
            | 0x3000
            | 0xe000..=0xf8ff
            | 0xfeff
            | 0xfff9..=0xfffb
            | 0xe0001
            | 0xe0020..=0xe007f
            | 0xf0000..=0x10ffff
    )
}

#[cfg(test)]
mod tests {
    use super::py_repr;

    #[test]
    fn repr_doubles_backslashes_and_picks_quotes_like_python() {
        assert_eq!(py_repr(r"C:\a\b"), r"'C:\\a\\b'");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("a\u{7f}"), "'a\\x7f'");
    }
}
