use crate::Crash;
use ctx_guard_common::decode_ignoring_errors;
use ctx_guard_common::pyjson::{
    parse_with, ParseError, ParseOptions, Value, PY_INT_MAX_STR_DIGITS,
};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

/// Each lone surrogate a JSON escape makes is held as `SURROGATE_BASE + (code - 0xD800)`, a
/// private-use char, so it stays one char and can be written back as `\udXXX`.
pub const SURROGATE_BASE: u32 = 0x10F800;

/// How many containers a transcript line may nest before `json.loads` raises `RecursionError`.
const LINE_DEPTH: usize = 9998;

const READ_BUFFER: usize = 64 * 1024;

fn options() -> ParseOptions {
    ParseOptions {
        surrogate_base: Some(SURROGATE_BASE),
        int_max_str_digits: Some(PY_INT_MAX_STR_DIGITS),
        max_depth: Some(LINE_DEPTH),
        reject_constants: false,
    }
}

/// Lines as Python's text mode splits them: at `\n`, `\r` and `\r\n`. Splitting on each of `\r`
/// and `\n` adds only empty lines, and those never parse.
fn raw_lines(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes.split(|&byte| byte == b'\n' || byte == b'\r')
}

/// One parsed line: `None` when it does not parse, a crash when it nests too deep.
fn parse_line(line: &[u8]) -> Result<Option<Value>, Crash> {
    let text = decode_ignoring_errors(line);
    match parse_with(&text, options()) {
        Ok(parsed) => Ok(Some(parsed.value)),
        Err(ParseError::Syntax(_)) => Ok(None),
        Err(ParseError::Depth(_)) => Err(Crash("maximum recursion depth exceeded")),
    }
}

/// Hands each JSON object of a transcript to `visit` as it is read, one line in memory at a
/// time. A file that cannot be opened has none; a read error ends it like Python's `OSError`.
pub fn for_each_entry(
    path: &Path,
    mut visit: impl FnMut(Value) -> Result<(), Crash>,
) -> Result<(), Crash> {
    let Ok(file) = File::open(path) else {
        return Ok(());
    };
    let mut reader = BufReader::with_capacity(READ_BUFFER, file);
    let mut chunk = Vec::new();
    while next_chunk(&mut reader, &mut chunk) {
        visit_chunk(&chunk, &mut visit)?;
    }
    Ok(())
}

/// Reads up to and including the next `\n`; false at the end of the file or on a read error.
fn next_chunk(reader: &mut impl BufRead, chunk: &mut Vec<u8>) -> bool {
    chunk.clear();
    matches!(reader.read_until(b'\n', chunk), Ok(read) if read > 0)
}

fn visit_chunk(
    chunk: &[u8],
    visit: &mut impl FnMut(Value) -> Result<(), Crash>,
) -> Result<(), Crash> {
    for line in raw_lines(chunk) {
        if let Some(entry @ Value::Dict(_)) = parse_line(line)? {
            visit(entry)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{parse_line, raw_lines};
    use ctx_guard_common::pyjson::Value;

    #[test]
    fn carriage_returns_split_lines_too() {
        let lines: Vec<&[u8]> = raw_lines(b"a\r\nb\rc\n").collect();
        assert_eq!(lines, [&b"a"[..], b"", b"b", b"c", b""]);
    }

    #[test]
    fn junk_and_a_bom_do_not_parse() {
        assert!(matches!(parse_line(b"{oops"), Ok(None)));
        assert!(matches!(parse_line("\u{feff}{}".as_bytes()), Ok(None)));
        assert!(matches!(parse_line(b""), Ok(None)));
    }

    #[test]
    fn invalid_utf8_is_dropped_before_parsing() {
        assert!(matches!(
            parse_line(b"{\"a\": \"x\xff\"}"),
            Ok(Some(Value::Dict(_)))
        ));
    }

    fn parses_at_depth(depth: usize) -> Option<bool> {
        let line = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        let worker = std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn(move || parse_line(line.as_bytes()).is_ok());
        worker.ok()?.join().ok()
    }

    #[test]
    fn deep_nesting_crashes_but_its_limit_does_not() {
        assert_eq!(parses_at_depth(9998), Some(true));
        assert_eq!(parses_at_depth(9999), Some(false));
    }
}
