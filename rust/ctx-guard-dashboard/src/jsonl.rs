use crate::num::Num;
use crate::Crash;
use ctx_guard_common::pyjson::{
    parse_with, ParseError, ParseOptions, Value, PY_INT_MAX_STR_DIGITS,
};
use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use ctx_guard_common::surrogates::SURROGATE_BASE;

/// How many containers a JSONL line may nest before `json.loads` raises `RecursionError`.
pub const LOG_LINE_DEPTH: usize = 9996;
/// The same for a transcript line, read two frames deeper.
pub const TRANSCRIPT_LINE_DEPTH: usize = 9994;

/// `bytes.splitlines()`: lines end at `\n`, `\r` or `\r\n`.
pub fn split_lines(raw: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut at = 0;
    while at < raw.len() {
        match raw[at] {
            b'\n' => {
                lines.push(&raw[start..at]);
                at += 1;
                start = at;
            }
            b'\r' => {
                lines.push(&raw[start..at]);
                at += if raw.get(at + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
                start = at;
            }
            _ => at += 1,
        }
    }
    if start < raw.len() {
        lines.push(&raw[start..]);
    }
    lines
}

/// `bytes.strip()`: ASCII whitespace only.
pub fn strip_ascii(line: &[u8]) -> &[u8] {
    let is_space = |byte: &u8| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c);
    let start = line.iter().position(|b| !is_space(b)).unwrap_or(line.len());
    let end = line
        .iter()
        .rposition(|b| !is_space(b))
        .map_or(start, |at| at + 1);
    &line[start..end]
}

/// `bytes.decode("utf-8", "surrogatepass")`: an encoded surrogate becomes its place-holder.
pub fn decode_surrogatepass(bytes: &[u8]) -> Option<String> {
    let mut out = String::with_capacity(bytes.len());
    let mut rest = bytes;
    loop {
        match std::str::from_utf8(rest) {
            Ok(text) => {
                out.push_str(text);
                return Some(out);
            }
            Err(error) => {
                let valid = error.valid_up_to();
                out.push_str(std::str::from_utf8(&rest[..valid]).ok()?);
                out.push(encoded_surrogate(&rest[valid..])?);
                rest = &rest[valid + 3..];
            }
        }
    }
}

fn encoded_surrogate(bytes: &[u8]) -> Option<char> {
    match bytes {
        [0xED, second @ 0xA0..=0xBF, third @ 0x80..=0xBF, ..] => {
            let code = 0xD000 | ((*second as u32 & 0x3F) << 6) | (*third as u32 & 0x3F);
            char::from_u32(SURROGATE_BASE + code - 0xD800)
        }
        _ => None,
    }
}

/// The text `json.loads(bytes)` decodes; `None` where it raises `ValueError`. UTF-16 and UTF-32
/// input is not decoded and counts as unreadable.
fn decoded_line(line: &[u8]) -> Option<String> {
    if line.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return decode_surrogatepass(&line[3..]);
    }
    if looks_wide(line) {
        return None;
    }
    decode_surrogatepass(line)
}

fn looks_wide(line: &[u8]) -> bool {
    let bom = line.starts_with(&[0xFE, 0xFF]) || line.starts_with(&[0xFF, 0xFE]);
    let nul_start = match line.len() {
        2 => line[0] == 0 || line[1] == 0,
        len if len >= 4 => line[0] == 0 || line[1] == 0,
        _ => false,
    };
    bom || nul_start
}

/// `json.loads(line)`: `Ok(None)` for a line Python skips, `Err` for its `RecursionError`.
pub fn parse_line(line: &[u8], max_depth: usize) -> Result<Option<Value>, Crash> {
    let Some(text) = decoded_line(line) else {
        return Ok(None);
    };
    parse_text(&text, max_depth, false)
}

pub fn parse_text(
    text: &str,
    max_depth: usize,
    reject_constants: bool,
) -> Result<Option<Value>, Crash> {
    match parse_with(text, options(max_depth, reject_constants)) {
        Ok(parsed) => Ok(Some(parsed.value)),
        Err(ParseError::Syntax(_)) => Ok(None),
        Err(ParseError::Depth(_)) => Err(Crash),
    }
}

pub fn options(max_depth: usize, reject_constants: bool) -> ParseOptions {
    ParseOptions {
        surrogate_base: Some(SURROGATE_BASE),
        int_max_str_digits: Some(PY_INT_MAX_STR_DIGITS),
        max_depth: Some(max_depth),
        reject_constants,
    }
}

const YEAR_3000: f64 = 32_503_680_000.0;
const NAME_FIELDS: [&str; 3] = ["hook", "result", "session_id"];

/// False for a number no clock wrote: NaN, negative, or milliseconds, which no date can show.
fn has_real_time(row: &Value) -> bool {
    let known = row.get("ts").and_then(Num::of);
    known.is_none_or(|ts| ts.ge(&Num::small(0)) && ts.lt(&Num::Float(YEAR_3000)))
}

/// One damaged log line must not take the whole dashboard down, so it is left out like a line that is not JSON.
fn is_usable_row(row: &Value) -> bool {
    let has_names = !NAME_FIELDS
        .iter()
        .any(|name| matches!(row.get(name), Some(Value::List(_) | Value::Dict(_))));
    matches!(row, Value::Dict(_)) && has_real_time(row) && has_names
}

fn parse_records(raw: &[u8]) -> Result<Vec<Value>, Crash> {
    let mut records = Vec::new();
    for line in split_lines(raw) {
        let line = strip_ascii(line);
        if line.is_empty() {
            continue;
        }
        if let Some(record) = parse_line(line, LOG_LINE_DEPTH)?.filter(is_usable_row) {
            records.push(record);
        }
    }
    Ok(records)
}

/// `_validate_path`: the resolved path, only when it exists inside `root`.
pub fn validate_path(path: &Path, root: &Path) -> Option<PathBuf> {
    let resolved = ctx_guard_common::canonical(path).ok()?;
    let root = ctx_guard_common::canonical(root).unwrap_or_else(|_| root.to_path_buf());
    resolved.starts_with(&root).then_some(resolved)
}

/// The parsed records of one JSONL file; only bytes appended since the last call are parsed.
pub struct JsonlCache {
    path: PathBuf,
    offset: u64,
    inode: Option<u64>,
    rotated: bool,
    records: Arc<Vec<Value>>,
}

enum Fresh {
    Records(Vec<Value>),
    Nothing,
}

/// `os.stat(path).st_ino`: what tells a rotated file from the one read before.
#[cfg(unix)]
fn file_id(_path: &Path, metadata: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    metadata.ino()
}

/// `st_ino` on Windows: the file index the system keeps for the open file, 0 when it cannot be read.
#[cfg(windows)]
fn file_id(path: &Path, _metadata: &std::fs::Metadata) -> u64 {
    File::open(path)
        .ok()
        .and_then(|file| windows_file::index(&file))
        .unwrap_or(0)
}

#[cfg(windows)]
mod windows_file {
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    #[derive(Default)]
    struct ByHandleFileInformation {
        attributes: u32,
        creation_time: [u32; 2],
        access_time: [u32; 2],
        write_time: [u32; 2],
        volume_serial: u32,
        size_high: u32,
        size_low: u32,
        links: u32,
        index_high: u32,
        index_low: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(
            file: *mut std::ffi::c_void,
            info: *mut ByHandleFileInformation,
        ) -> i32;
    }

    pub fn index(file: &std::fs::File) -> Option<u64> {
        let mut info = ByHandleFileInformation::default();
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
        (ok != 0).then(|| (u64::from(info.index_high) << 32) | u64::from(info.index_low))
    }
}

impl JsonlCache {
    pub fn new(path: PathBuf) -> JsonlCache {
        JsonlCache {
            path,
            offset: 0,
            inode: None,
            rotated: false,
            records: Arc::new(Vec::new()),
        }
    }

    pub fn records(&mut self, root: &Path) -> Result<Arc<Vec<Value>>, Crash> {
        let fresh = self.read_new(root)?;
        let fresh = match fresh {
            Fresh::Records(records) => records,
            Fresh::Nothing => Vec::new(),
        };
        if self.rotated {
            self.records = Arc::new(fresh);
        } else if !fresh.is_empty() {
            let mut joined = (*self.records).clone();
            joined.extend(fresh);
            self.records = Arc::new(joined);
        }
        Ok(self.records.clone())
    }

    fn read_new(&mut self, root: &Path) -> Result<Fresh, Crash> {
        self.rotated = false;
        let Some(resolved) = validate_path(&self.path, root) else {
            self.forget_vanished_file();
            return Ok(Fresh::Nothing);
        };
        let metadata = match std::fs::metadata(&resolved) {
            Ok(metadata) => metadata,
            Err(error) => return Ok(self.after_error(error.kind())),
        };
        let inode = file_id(&resolved, &metadata);
        if self.was_replaced(inode, metadata.len()) {
            self.offset = 0;
            self.rotated = true;
        }
        self.inode = Some(inode);
        if metadata.len() <= self.offset {
            return Ok(Fresh::Nothing);
        }
        match self.read_complete_lines(&resolved) {
            Ok(chunk) => parse_records(&chunk).map(Fresh::Records),
            Err(error) => Ok(self.after_error(error.kind())),
        }
    }

    fn after_error(&mut self, kind: ErrorKind) -> Fresh {
        if kind == ErrorKind::NotFound {
            self.forget_vanished_file();
        }
        Fresh::Nothing
    }

    fn was_replaced(&self, inode: u64, size: u64) -> bool {
        match self.inode {
            None => false,
            Some(known) => inode != known || size < self.offset,
        }
    }

    fn read_complete_lines(&mut self, resolved: &Path) -> std::io::Result<Vec<u8>> {
        let mut file = File::open(resolved)?;
        file.seek(SeekFrom::Start(self.offset))?;
        let mut chunk = Vec::new();
        file.read_to_end(&mut chunk)?;
        let end = chunk
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |at| at + 1);
        self.offset += end as u64;
        chunk.truncate(end);
        Ok(chunk)
    }

    fn forget_vanished_file(&mut self) {
        self.offset = 0;
        self.inode = None;
        self.rotated = true;
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_surrogatepass, split_lines, strip_ascii, SURROGATE_BASE};

    #[test]
    fn splits_lines_like_bytes_splitlines() {
        let lines = split_lines(b"a\nb\r\nc\rd");
        assert_eq!(lines, vec![&b"a"[..], b"b", b"c", b"d"]);
        assert_eq!(strip_ascii(b" \x0bx\t\x0c"), b"x");
    }

    #[test]
    fn keeps_an_encoded_surrogate() {
        let text = decode_surrogatepass(b"a\xed\xa0\x80b").unwrap();
        let held = char::from_u32(SURROGATE_BASE).unwrap();
        assert_eq!(text, format!("a{held}b"));
        assert!(decode_surrogatepass(b"\xff").is_none());
    }
}
