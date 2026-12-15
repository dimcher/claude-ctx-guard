use std::borrow::Cow;

/// What a Python text-mode `write` puts on disk or on a stream: on Windows each `\n` becomes `\r\n`.
pub fn newlines(text: &str) -> Cow<'_, str> {
    if cfg!(windows) && text.contains('\n') {
        Cow::Owned(text.replace('\n', "\r\n"))
    } else {
        Cow::Borrowed(text)
    }
}

/// `print(text)` to stdout.
pub fn print_line(text: &str) {
    print!("{}", newlines(&format!("{text}\n")));
}

/// `print(text, end="", file=sys.stderr)`.
pub fn print_err(text: &str) {
    eprint!("{}", newlines(text));
}

/// `print(text, file=sys.stderr)`.
pub fn print_err_line(text: &str) {
    print_err(&format!("{text}\n"));
}

/// Bytes decoded as `open(path).read()` does before newline translation, `None` where Python
/// raises `UnicodeDecodeError`.
#[cfg(not(windows))]
pub fn decode_locale(bytes: &[u8]) -> Option<String> {
    String::from_utf8(bytes.to_vec()).ok()
}

/// Windows Python's locale encoding is the ANSI code page, `cp1252` on most machines.
#[cfg(windows)]
pub fn decode_locale(bytes: &[u8]) -> Option<String> {
    match windows_codepage::ansi() {
        windows_codepage::UTF8 => String::from_utf8(bytes.to_vec()).ok(),
        windows_codepage::WESTERN => decode_cp1252(bytes),
        other => windows_codepage::decode(other, bytes),
    }
}

/// The bytes 0x80 to 0x9F of Python's `cp1252` codec; 0 marks a byte it refuses.
const CP1252_HIGH: [u16; 32] = [
    0x20AC, 0, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039,
    0x0152, 0, 0x017D, 0, 0, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC,
    0x2122, 0x0161, 0x203A, 0x0153, 0, 0x017E, 0x0178,
];

/// Python's `bytes.decode("cp1252")`.
pub fn decode_cp1252(bytes: &[u8]) -> Option<String> {
    bytes.iter().map(|&byte| cp1252_char(byte)).collect()
}

fn cp1252_char(byte: u8) -> Option<char> {
    match byte {
        0x80..=0x9F => match CP1252_HIGH[usize::from(byte - 0x80)] {
            0 => None,
            code => char::from_u32(u32::from(code)),
        },
        _ => Some(char::from(byte)),
    }
}

#[cfg(windows)]
mod windows_codepage {
    pub const UTF8: u32 = 65001;
    pub const WESTERN: u32 = 1252;
    const MB_ERR_INVALID_CHARS: u32 = 8;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetACP() -> u32;
        fn MultiByteToWideChar(
            code_page: u32,
            flags: u32,
            text: *const u8,
            text_len: i32,
            wide: *mut u16,
            wide_len: i32,
        ) -> i32;
    }

    pub fn ansi() -> u32 {
        unsafe { GetACP() }
    }

    /// A strict decode in a code page Python has no table of its own for.
    pub fn decode(code_page: u32, bytes: &[u8]) -> Option<String> {
        if bytes.is_empty() {
            return Some(String::new());
        }
        let wide_len = convert(code_page, bytes, &mut [])?;
        let mut wide = vec![0u16; usize::try_from(wide_len).ok()?];
        convert(code_page, bytes, &mut wide)?;
        String::from_utf16(&wide).ok()
    }

    fn convert(code_page: u32, bytes: &[u8], wide: &mut [u16]) -> Option<i32> {
        let len = i32::try_from(bytes.len()).ok()?;
        let wide_len = i32::try_from(wide.len()).ok()?;
        let pointer = if wide.is_empty() {
            std::ptr::null_mut()
        } else {
            wide.as_mut_ptr()
        };
        let written = unsafe {
            MultiByteToWideChar(
                code_page,
                MB_ERR_INVALID_CHARS,
                bytes.as_ptr(),
                len,
                pointer,
                wide_len,
            )
        };
        (written > 0).then_some(written)
    }
}

#[cfg(test)]
mod tests {
    use super::decode_cp1252;

    #[test]
    fn cp1252_reads_like_python() {
        assert_eq!(
            decode_cp1252(b"a\xff\x80\x9f").as_deref(),
            Some("a\u{ff}\u{20ac}\u{178}")
        );
        for refused in [0x81u8, 0x8D, 0x8F, 0x90, 0x9D] {
            assert_eq!(decode_cp1252(&[b'x', refused]), None);
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn newlines_stay_as_written_off_windows() {
        assert_eq!(super::newlines("a\nb\n"), "a\nb\n");
    }

    #[cfg(windows)]
    #[test]
    fn newlines_become_crlf_on_windows() {
        assert_eq!(super::newlines("a\nb\n"), "a\r\nb\r\n");
    }
}
