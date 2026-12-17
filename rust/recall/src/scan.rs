use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Instant;

use ctx_guard_common::pyjson::{self, ParseError, ParseOptions, Value, PY_INT_MAX_STR_DIGITS};
use ctx_guard_common::pytext::translate_newlines;
use recall_core::db::spill_dir_text;
use recall_core::error::{RecallError, Result};
use recall_core::text::{FENCE_MARK, HEADER_MARK, ORIGIN_ASSISTANT, ORIGIN_TOOL, ORIGIN_USER};
use regex::Regex;

const BOUNDARY_MARKER: &[u8] = b"\"compact_boundary\"";
const SCAN_BLOCK_BYTES: i64 = 4 * 1024 * 1024;
const FIRST_RUN_TAIL_BYTES: i64 = 16 * 1024 * 1024;
const MAX_SEGMENT_BYTES: i64 = 32 * 1024 * 1024;
const STEP_BYTES: i64 = 2 * 1024 * 1024;
const MAX_SEGMENT_CHARS: usize = 2_000_000;
pub const MAX_SPILL_FILES: usize = 20;
const MAX_SPILL_CHARS: usize = 200_000;
const MAX_SPILL_BYTES: usize = MAX_SPILL_CHARS * 4 + 8;
const MAX_TOOL_INPUT_CHARS: usize = 1000;
const HEAD_BYTES: usize = 1024;

/// Text of the transcript lines in [start, reached), by origin. complete is false when a deadline cut it short.
pub struct Segment {
    pub reached: i64,
    pub texts: Vec<(String, String)>,
}

pub struct Boundaries {
    pub found: Vec<(i64, i64)>,
    pub reached: i64,
    pub complete: bool,
}

fn read_up_to(file: &mut File, count: i64) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    file.take(count as u64).read_to_end(&mut data)?;
    Ok(data)
}

fn file_size(path: &Path) -> Result<i64> {
    Ok(fs::metadata(path)?.len() as i64)
}

fn line_start_at_or_after(path: &Path, offset: i64) -> Result<i64> {
    if offset <= 0 {
        return Ok(0);
    }
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start((offset - 1) as u64))?;
    let data = read_up_to(&mut file, SCAN_BLOCK_BYTES)?;
    match data.iter().position(|byte| *byte == b'\n') {
        Some(newline) => Ok(offset + newline as i64),
        None => file_size(path),
    }
}

/// Where a session seen for the first time is scanned from: the last FIRST_RUN_TAIL_BYTES, from a line start.
pub fn first_run_start(path: &Path) -> Result<i64> {
    let size = file_size(path)?;
    line_start_at_or_after(path, (size - FIRST_RUN_TAIL_BYTES).max(0))
}

/// The inode of the file, or its file index on Windows.
#[cfg(unix)]
fn file_index(path: &Path) -> Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(fs::metadata(path)?.ino())
}

#[cfg(windows)]
fn file_index(path: &Path) -> Result<u64> {
    fs::metadata(path)?;
    Ok(windows_file::index(&File::open(path)?).unwrap_or(0))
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

pub struct Identity {
    pub inode: u64,
    pub head: String,
}

fn first_line_hash(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let data = read_up_to(&mut file, HEAD_BYTES as i64)?;
    let head = data.split(|byte| *byte == b'\n').next().unwrap_or(&[]);
    Ok(if head.is_empty() {
        String::new()
    } else {
        recall_core::sha1::hex_digest(head)
    })
}

/// What tells one transcript file from a rewritten one: its inode and a hash of its first bytes.
pub fn transcript_identity(path: &Path) -> Result<Identity> {
    let inode = file_index(path)?;
    Ok(Identity {
        inode,
        head: first_line_hash(path)?,
    })
}

pub fn transcript_size(path: &Path) -> Result<i64> {
    file_size(path)
}

fn contains_marker(raw: &[u8]) -> bool {
    raw.windows(BOUNDARY_MARKER.len())
        .any(|window| window == BOUNDARY_MARKER)
}

fn parse_options() -> ParseOptions {
    ParseOptions {
        int_max_str_digits: Some(PY_INT_MAX_STR_DIGITS),
        ..ParseOptions::default()
    }
}

/// The JSON object on a transcript line, or None for anything else.
fn parse_entry(line: &str) -> Result<Option<Value>> {
    match pyjson::parse_with(line, parse_options()) {
        Ok(parsed) => Ok(Some(parsed.value).filter(|v| matches!(v, Value::Dict(_)))),
        Err(ParseError::Syntax(_)) => Ok(None),
        Err(ParseError::Depth(_)) => Err(RecallError::Python("RecursionError")),
    }
}

fn is_compact_boundary(entry: &Value) -> bool {
    let is = |key: &str, wanted: &str| matches!(entry.get(key), Some(Value::Str(s)) if s == wanted);
    is("type", "system") && is("subtype", "compact_boundary")
}

fn is_boundary_line(raw: &[u8]) -> Result<bool> {
    if !contains_marker(raw) {
        return Ok(false);
    }
    let entry = parse_entry(&String::from_utf8_lossy(raw))?;
    Ok(entry.is_some_and(|e| is_compact_boundary(&e)))
}

fn boundaries_in(data: &[u8], base: i64) -> Result<Vec<(i64, i64)>> {
    let mut found = Vec::new();
    let mut position = 0i64;
    for raw in data.split(|byte| *byte == b'\n') {
        if is_boundary_line(raw)? {
            found.push((base + position, base + position + raw.len() as i64 + 1));
        }
        position += raw.len() as i64 + 1;
    }
    Ok(found)
}

/// The compact boundary lines from start, the offset reached and whether the end of the file was reached.
pub fn find_boundaries(path: &Path, start: i64, deadline: Instant) -> Result<Boundaries> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(start as u64))?;
    let mut found = Vec::new();
    let mut offset = start;
    let mut carry: Vec<u8> = Vec::new();
    let mut complete = false;
    while Instant::now() < deadline {
        let block = read_up_to(&mut file, SCAN_BLOCK_BYTES)?;
        if block.is_empty() {
            complete = true;
            break;
        }
        carry.extend_from_slice(&block);
        let end = carry.iter().rposition(|b| *b == b'\n').map_or(0, |p| p + 1);
        found.extend(boundaries_in(&carry[..end], offset)?);
        offset += end as i64;
        carry.drain(..end);
    }
    Ok(Boundaries {
        found,
        reached: offset,
        complete,
    })
}

fn read_range(path: &Path, start: i64, end: i64) -> Result<Vec<u8>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(start as u64))?;
    read_up_to(&mut file, end - start)
}

fn step_end(path: &Path, start: i64, end: i64) -> Result<i64> {
    Ok(end.min(line_start_at_or_after(path, start + STEP_BYTES)?))
}

fn first_chars(text: &str, count: usize) -> String {
    text.chars().take(count).collect()
}

fn tool_input_text(block: &Value) -> String {
    let input = block.get("input").cloned().unwrap_or(Value::Null);
    first_chars(&pyjson::dumps(&input, false), MAX_TOOL_INPUT_CHARS)
}

fn block_pieces(block: &Value, role: &str) -> Vec<(String, String)> {
    match block.get("type") {
        Some(Value::Str(kind)) if kind == "text" => text_piece(block.get("text"), role),
        Some(Value::Str(kind)) if kind == "tool_use" => {
            vec![(ORIGIN_ASSISTANT.to_string(), tool_input_text(block))]
        }
        Some(Value::Str(kind)) if kind == "tool_result" => {
            content_pieces(block.get("content"), ORIGIN_TOOL)
        }
        _ => Vec::new(),
    }
}

fn text_piece(text: Option<&Value>, role: &str) -> Vec<(String, String)> {
    match text {
        Some(Value::Str(body)) => vec![(role.to_string(), body.clone())],
        _ => Vec::new(),
    }
}

fn content_pieces(content: Option<&Value>, role: &str) -> Vec<(String, String)> {
    match content {
        Some(Value::Str(text)) => vec![(role.to_string(), text.clone())],
        Some(Value::List(blocks)) => blocks
            .iter()
            .filter(|block| matches!(block, Value::Dict(_)))
            .flat_map(|block| block_pieces(block, role))
            .collect(),
        _ => Vec::new(),
    }
}

fn role_of(entry: &Value) -> Result<Option<&'static str>> {
    match entry.get("type") {
        Some(Value::List(_) | Value::Dict(_)) => Err(RecallError::Python("TypeError")),
        Some(Value::Str(kind)) if kind == "user" => Ok(Some(ORIGIN_USER)),
        Some(Value::Str(kind)) if kind == "assistant" => Ok(Some(ORIGIN_ASSISTANT)),
        _ => Ok(None),
    }
}

fn is_skipped_entry(entry: &Value) -> bool {
    ["isCompactSummary", "isSidechain", "isMeta"]
        .iter()
        .any(|key| entry.get(key).is_some_and(Value::truthy))
}

fn quotes_recall(text: &str) -> bool {
    text.contains(FENCE_MARK) || text.contains(HEADER_MARK)
}

fn entry_pieces(entry: &Value) -> Result<Vec<(String, String)>> {
    let Some(role) = role_of(entry)? else {
        return Ok(Vec::new());
    };
    if is_skipped_entry(entry) {
        return Ok(Vec::new());
    }
    let message = entry.get("message").filter(|m| matches!(m, Value::Dict(_)));
    let pieces = message.map_or_else(Vec::new, |m| content_pieces(m.get("content"), role));
    Ok(pieces
        .into_iter()
        .filter(|(_, text)| !quotes_recall(text))
        .collect())
}

fn line_pieces(raw: &[u8]) -> Result<Vec<(String, String)>> {
    if raw.trim_ascii().is_empty() {
        return Ok(Vec::new());
    }
    match parse_entry(&String::from_utf8_lossy(raw))? {
        Some(entry) => entry_pieces(&entry),
        None => Ok(Vec::new()),
    }
}

#[derive(Default)]
struct NewestText {
    pieces: VecDeque<(String, String)>,
    size: usize,
}

impl NewestText {
    fn add(&mut self, origin: String, text: String) {
        let count = text.chars().count();
        let kept: String = if count > MAX_SEGMENT_CHARS {
            text.chars().skip(count - MAX_SEGMENT_CHARS).collect()
        } else {
            text
        };
        self.size += kept.chars().count();
        self.pieces.push_back((origin, kept));
        while self.size > MAX_SEGMENT_CHARS {
            if let Some((_, dropped)) = self.pieces.pop_front() {
                self.size -= dropped.chars().count();
            }
        }
    }

    fn by_origin(&self) -> Vec<(String, String)> {
        let mut grouped: Vec<(String, String)> = Vec::new();
        for (origin, text) in &self.pieces {
            match grouped.iter_mut().find(|(name, _)| name == origin) {
                Some(slot) => slot.1.push_str(&format!("{text}\n")),
                None => grouped.push((origin.clone(), format!("{text}\n"))),
            }
        }
        grouped
    }
}

/// The readable text of the lines from start toward end by origin, one step of at most STEP_BYTES.
pub fn segment_texts(path: &Path, start: i64, end: i64, deadline: Instant) -> Result<Segment> {
    let first = start.max(end - MAX_SEGMENT_BYTES);
    let stop = step_end(path, first, end)?;
    let mut kept = NewestText::default();
    let mut position = 0i64;
    for raw in read_range(path, first, stop)?.split(|byte| *byte == b'\n') {
        if Instant::now() >= deadline {
            return Ok(Segment {
                reached: first + position,
                texts: kept.by_origin(),
            });
        }
        for (origin, text) in line_pieces(raw)? {
            kept.add(origin, text);
        }
        position += raw.len() as i64 + 1;
    }
    Ok(Segment {
        reached: stop,
        texts: kept.by_origin(),
    })
}

fn spill_pattern() -> Regex {
    let dir = regex::escape(&spill_dir_text());
    Regex::new(&format!(
        r"{dir}[\\/][\p{{L}}\p{{N}}_.\-]*[\p{{L}}\p{{N}}_]"
    ))
    .expect("spill pattern compiles")
}

/// Spill files the text mentions that still exist, each once, at most MAX_SPILL_FILES.
pub fn spill_paths(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for hit in spill_pattern().find_iter(text) {
        let path = hit.as_str();
        if !found.iter().any(|known| known == path) && Path::new(path).is_file() {
            found.push(path.to_string());
        }
    }
    found.truncate(MAX_SPILL_FILES);
    found
}

/// The first MAX_SPILL_CHARS characters of the spill file, read as UTF-8 text with bad bytes replaced.
pub fn read_spill(path: &str) -> std::io::Result<String> {
    let mut data = Vec::new();
    File::open(path)?
        .take(MAX_SPILL_BYTES as u64)
        .read_to_end(&mut data)?;
    let text = translate_newlines(&String::from_utf8_lossy(&data));
    Ok(first_chars(&text, MAX_SPILL_CHARS))
}
