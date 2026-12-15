use crate::pynum::Crash;
use crate::surrogates::held_code;
use std::io::{self, Write};

/// What `print` writes after each line: Python's text-mode stdout turns `\n` into `\r\n` on
/// Windows.
#[cfg(windows)]
pub const LINE_END: &str = "\r\n";
#[cfg(not(windows))]
pub const LINE_END: &str = "\n";

/// How `sys.stdout` handles a lone surrogate it has to encode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Errors {
    /// `surrogateescape`: `\udc80`..`\udcff` go out as the raw byte, any other surrogate raises.
    Escape,
    /// `strict`, or a handler name Python cannot look up: every lone surrogate raises.
    Strict,
    /// `replace`: each surrogate becomes `?`.
    Replace,
    /// `ignore`: each surrogate is dropped.
    Ignore,
    /// `backslashreplace` or `namereplace`: each surrogate becomes `\udcXX`.
    Backslash,
    /// `surrogatepass`: each surrogate is written as its three UTF-8 style bytes.
    Pass,
    /// `xmlcharrefreplace`: each surrogate becomes `&#NNNNN;`.
    XmlRef,
}

/// The error handler named after the colon in `PYTHONIOENCODING`.
fn named_errors(name: &str) -> Errors {
    match name {
        "surrogateescape" => Errors::Escape,
        "replace" => Errors::Replace,
        "ignore" => Errors::Ignore,
        "backslashreplace" | "namereplace" => Errors::Backslash,
        "surrogatepass" => Errors::Pass,
        "xmlcharrefreplace" => Errors::XmlRef,
        _ => Errors::Strict,
    }
}

/// The handler `PYTHONIOENCODING` (`encoding:errors`) sets: its errors part when given, else
/// `strict` when it names an encoding, else none.
fn io_encoding_errors() -> Option<Errors> {
    let value = std::env::var_os("PYTHONIOENCODING")?;
    let text = value.to_str()?;
    let (encoding, errors) = text.split_once(':').unwrap_or((text, ""));
    if !errors.is_empty() {
        return Some(named_errors(errors));
    }
    (!encoding.is_empty()).then_some(Errors::Strict)
}

const ESCAPING_LOCALES: [&str; 5] = ["C", "POSIX", "C.UTF-8", "C.utf8", "UTF-8"];

/// CPython's stdio errors: the handler `PYTHONIOENCODING` names wins; else UTF-8 mode, the C or POSIX locale, or a locale CPython
/// coerces the C locale to, gives `surrogateescape`; any other locale gives `strict`.
pub fn stdout_errors() -> Errors {
    if let Some(errors) = io_encoding_errors() {
        return errors;
    }
    if std::env::var_os("PYTHONUTF8").is_some_and(|v| v == "1") {
        return Errors::Escape;
    }
    match ctype_locale() {
        None => Errors::Escape,
        Some(name) if ESCAPING_LOCALES.contains(&name.as_str()) => Errors::Escape,
        Some(_) => Errors::Strict,
    }
}

#[cfg(unix)]
fn ctype_locale() -> Option<String> {
    let empty = c"";
    let name = unsafe { libc::setlocale(libc::LC_CTYPE, empty.as_ptr()) };
    if name.is_null() {
        return None;
    }
    let text = unsafe { std::ffi::CStr::from_ptr(name) };
    Some(text.to_string_lossy().into_owned())
}

#[cfg(not(unix))]
fn ctype_locale() -> Option<String> {
    Some(String::new())
}

/// What one lone surrogate becomes under `errors`, or the `UnicodeEncodeError` it raises.
fn encode_surrogate(code: u32, errors: Errors, out: &mut Vec<u8>) -> Result<(), Crash> {
    match errors {
        Errors::Escape if (0xDC80..=0xDCFF).contains(&code) => out.push((code - 0xDC00) as u8),
        Errors::Escape | Errors::Strict => return Err(Crash),
        Errors::Replace => out.push(b'?'),
        Errors::Ignore => {}
        Errors::Backslash => out.extend_from_slice(format!("\\u{code:04x}").as_bytes()),
        Errors::Pass => out.extend_from_slice(&[
            0xE0 | (code >> 12) as u8,
            0x80 | ((code >> 6) & 0x3F) as u8,
            0x80 | (code & 0x3F) as u8,
        ]),
        Errors::XmlRef => out.extend_from_slice(format!("&#{code};").as_bytes()),
    }
    Ok(())
}

/// The bytes `print(text)` hands to stdout, or the `UnicodeEncodeError` that stops it before
/// any of the line is written.
pub fn encode(text: &str, errors: Errors) -> Result<Vec<u8>, Crash> {
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        match held_code(c) {
            None => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
            Some(code) => encode_surrogate(code, errors, &mut out)?,
        }
    }
    Ok(out)
}

/// `print` to stdout, one whole line at a time, the way Python's buffered text stdout does.
pub struct Printer<W: Write> {
    out: W,
    errors: Errors,
}

impl Printer<io::BufWriter<io::Stdout>> {
    pub fn stdout() -> Self {
        Printer {
            out: io::BufWriter::new(io::stdout()),
            errors: stdout_errors(),
        }
    }
}

impl<W: Write> Printer<W> {
    pub fn new(out: W, errors: Errors) -> Self {
        Printer { out, errors }
    }

    pub fn print(&mut self, line: &str) -> Result<(), Crash> {
        let mut bytes = encode(line, self.errors)?;
        bytes.extend_from_slice(LINE_END.as_bytes());
        let _ = self.out.write_all(&bytes);
        Ok(())
    }

    pub fn finish(mut self) -> W {
        let _ = self.out.flush();
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surrogates::placeholder;

    #[test]
    fn other_handlers_rewrite_each_surrogate() {
        let text: String = ['a', placeholder(0xDC80), 'b'].iter().collect();
        let encoded =
            |errors| String::from_utf8_lossy(&encode(&text, errors).unwrap()).into_owned();
        assert_eq!(encoded(Errors::Replace), "a?b");
        assert_eq!(encoded(Errors::Ignore), "ab");
        assert_eq!(encoded(Errors::Backslash), "a\\udc80b");
        assert_eq!(encoded(Errors::XmlRef), "a&#56448;b");
        assert_eq!(
            encode(&text, Errors::Pass),
            Ok(vec![b'a', 0xED, 0xB2, 0x80, b'b'])
        );
        assert_eq!(named_errors("Replace"), Errors::Strict);
    }

    #[test]
    fn surrogateescape_writes_the_raw_byte_and_strict_refuses() {
        let text: String = ['a', placeholder(0xDCFF)].iter().collect();
        assert_eq!(encode(&text, Errors::Escape), Ok(vec![b'a', 0xFF]));
        assert_eq!(encode(&text, Errors::Strict), Err(Crash));
        let high: String = [placeholder(0xD800)].iter().collect();
        assert_eq!(encode(&high, Errors::Escape), Err(Crash));
    }

    #[test]
    fn a_line_that_cannot_be_encoded_writes_nothing() {
        let mut printer = Printer::new(Vec::new(), Errors::Strict);
        assert!(printer.print("ok").is_ok());
        let bad: String = [placeholder(0xDC80)].iter().collect();
        assert!(printer.print(&bad).is_err());
        assert_eq!(printer.finish(), format!("ok{LINE_END}").into_bytes());
    }
}
