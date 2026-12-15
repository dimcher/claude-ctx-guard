use crate::pytext::{py_repr, py_split};
use std::io::{self, BufRead, Write};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SERVER_VERSION: &str = "BaseHTTP/0.6 ctx-guard-dashboard";
const MAX_LINE: usize = 65536;
const MAX_HEADERS: usize = 100;

const ERROR_PAGE_HEAD: &str = "<!DOCTYPE HTML>\n<html lang=\"en\">\n    <head>\n        <meta charset=\"utf-8\">\n        <title>Error response</title>\n    </head>\n    <body>\n        <h1>Error response</h1>\n";

/// The parsed header block, looked up the way `email.message.Message.get` does.
pub struct Headers {
    pairs: Vec<(String, String)>,
}

impl Headers {
    /// The first header with this name, case ignored.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// A request that reached a `do_` method.
pub struct Request {
    pub command: String,
    pub path: String,
    pub headers: Headers,
    /// A two-word request line: Python answers it as HTTP/0.9, with no status line or headers.
    pub simple: bool,
}

/// Collects one response the way `BaseHTTPRequestHandler` writes it.
pub struct Reply<W: Write> {
    out: W,
    with_headers: bool,
    buffer: Vec<u8>,
}

impl<W: Write> Reply<W> {
    pub fn new(out: W, with_headers: bool) -> Reply<W> {
        Reply {
            out,
            with_headers,
            buffer: Vec::new(),
        }
    }

    /// `send_response`: status line, then Server and Date.
    pub fn status(&mut self, code: u16, phrase: &str) {
        if self.with_headers {
            let line = format!("HTTP/1.0 {code} {phrase}\r\n");
            self.buffer.extend(latin1(&line));
        }
        self.header("Server", SERVER_VERSION);
        self.header("Date", &http_date(now_seconds()));
    }

    pub fn header(&mut self, name: &str, value: &str) {
        if self.with_headers {
            self.buffer.extend(latin1(&format!("{name}: {value}\r\n")));
        }
    }

    pub fn end_headers(&mut self) -> io::Result<()> {
        if self.with_headers {
            self.buffer.extend(b"\r\n");
        }
        let buffer = std::mem::take(&mut self.buffer);
        self.out.write_all(&buffer)
    }

    pub fn body(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.out.write_all(bytes)?;
        self.out.flush()
    }
}

fn latin1(text: &str) -> Vec<u8> {
    text.chars().map(|c| c as u32 as u8).collect()
}

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `email.utils.formatdate(t, usegmt=True)`.
pub fn http_date(seconds: u64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = seconds / 86400;
    let rest = seconds % 86400;
    let (year, month, day) = crate::localtime::ord_to_ymd(days as i64 + 719163);
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        DAYS[(days % 7) as usize],
        day,
        MONTHS[(month - 1) as usize],
        year,
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn standard_explain(code: u16) -> &'static str {
    match code {
        400 => "Bad request syntax or unsupported method",
        414 => "URI is too long",
        431 => {
            "The server is unwilling to process the request because its header fields are too large"
        }
        501 => "Server does not support this operation",
        505 => "Cannot fulfill request",
        _ => "???",
    }
}

/// `send_error(code, message, explain)`: the HTML error page; no body for HEAD.
pub fn send_error<W: Write>(
    out: W,
    with_headers: bool,
    with_body: bool,
    code: u16,
    message: &str,
    explain: Option<&str>,
) -> io::Result<()> {
    let explain = explain.unwrap_or(standard_explain(code));
    let page = format!(
        "{ERROR_PAGE_HEAD}        <p>Error code: {code}</p>\n        <p>Message: {}.</p>\n        <p>Error code explanation: {code} - {}.</p>\n    </body>\n</html>\n",
        html_escape(message),
        html_escape(explain)
    );
    let body = page.as_bytes();
    let mut reply = Reply::new(out, with_headers);
    reply.status(code, message);
    reply.header("Connection", "close");
    reply.header("Content-Type", "text/html;charset=utf-8");
    reply.header("Content-Length", &body.len().to_string());
    reply.end_headers()?;
    if with_body {
        reply.body(body)?;
    }
    Ok(())
}

/// `rfile.readline(limit)`: up to `limit` bytes, ending at the first newline.
pub fn read_line<R: BufRead>(reader: &mut R, limit: usize) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    while line.len() < limit {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            break;
        }
        let room = limit - line.len();
        let window = &available[..available.len().min(room)];
        match window.iter().position(|b| *b == b'\n') {
            Some(at) => {
                line.extend_from_slice(&window[..=at]);
                reader.consume(at + 1);
                return Ok(line);
            }
            None => {
                let taken = window.len();
                line.extend_from_slice(window);
                reader.consume(taken);
            }
        }
    }
    Ok(line)
}

fn decode_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|b| *b as char).collect()
}

/// What became of the request line and headers.
pub enum Outcome {
    Request(Request),
    /// The connection closes with nothing more to do: an error page went out, or there was no request.
    Finished,
}

/// The version part of a request line, as `parse_request` checks it.
enum Version {
    Fine,
    Bad,
    TooNew(String),
}

fn check_version(version: &str) -> Version {
    let Some(base) = version.strip_prefix("HTTP/") else {
        return Version::Bad;
    };
    let parts: Vec<&str> = base.split('.').collect();
    let digits = |p: &&str| !p.is_empty() && p.len() <= 10 && p.bytes().all(|b| b.is_ascii_digit());
    if parts.len() != 2 || !parts.iter().all(digits) {
        return Version::Bad;
    }
    let major: u64 = parts[0].parse().unwrap_or(0);
    if major >= 2 {
        Version::TooNew(base.to_string())
    } else {
        Version::Fine
    }
}

/// What `parse_request` rejects in the request line. Python 3.13.17 answers each with a status line and headers.
fn request_line_problem(words: &[&str], line: &str) -> Option<(u16, String)> {
    if words.len() >= 3 {
        let version = words[words.len() - 1];
        match check_version(version) {
            Version::Bad => {
                return Some((400, format!("Bad request version ({})", py_repr(version))))
            }
            Version::TooNew(base) => return Some((505, format!("Invalid HTTP version ({base})"))),
            Version::Fine => {}
        }
    }
    if !(2..=3).contains(&words.len()) {
        return Some((400, format!("Bad request syntax ({})", py_repr(line))));
    }
    if words.len() == 2 && words[0] != "GET" {
        return Some((
            400,
            format!("Bad HTTP/0.9 request type ({})", py_repr(words[0])),
        ));
    }
    None
}

fn single_leading_slash(path: &str) -> String {
    if path.starts_with("//") {
        format!("/{}", path.trim_start_matches('/'))
    } else {
        path.to_string()
    }
}

/// `handle_one_request` up to the call of the `do_` method.
pub fn read_request<R: BufRead, W: Write>(reader: &mut R, out: W) -> io::Result<Outcome> {
    let raw = read_line(reader, MAX_LINE + 1)?;
    if raw.len() > MAX_LINE {
        send_error(out, true, true, 414, "URI Too Long", None)?;
        return Ok(Outcome::Finished);
    }
    if raw.is_empty() {
        return Ok(Outcome::Finished);
    }
    let line = decode_latin1(&raw);
    let line = line.trim_end_matches(['\r', '\n']);
    let words = py_split(line);
    if words.is_empty() {
        return Ok(Outcome::Finished);
    }
    if let Some((code, message)) = request_line_problem(&words, line) {
        send_error(out, true, true, code, &message, None)?;
        return Ok(Outcome::Finished);
    }
    let simple = words.len() == 2;
    let (command, path) = (words[0].to_string(), single_leading_slash(words[1]));
    let headers = if simple {
        Headers { pairs: Vec::new() }
    } else {
        match read_header_block(reader)? {
            Ok(block) => parse_headers(&decode_latin1(&block)),
            Err(failure) => {
                let (message, explain) = failure.texts();
                send_error(out, true, command != "HEAD", 431, message, Some(explain))?;
                return Ok(Outcome::Finished);
            }
        }
    };
    Ok(Outcome::Request(Request {
        command,
        path,
        headers,
        simple,
    }))
}

enum HeaderFailure {
    LineTooLong,
    TooMany,
}

impl HeaderFailure {
    fn texts(&self) -> (&'static str, &'static str) {
        match self {
            HeaderFailure::LineTooLong => (
                "Line too long",
                "got more than 65536 bytes when reading header line",
            ),
            HeaderFailure::TooMany => ("Too many headers", "got more than 100 headers"),
        }
    }
}

/// `http.client._read_headers`: raw lines up to and including the blank one.
fn read_header_block<R: BufRead>(reader: &mut R) -> io::Result<Result<Vec<u8>, HeaderFailure>> {
    let mut block = Vec::new();
    let mut count = 0;
    loop {
        let line = read_line(reader, MAX_LINE + 1)?;
        if line.len() > MAX_LINE {
            return Ok(Err(HeaderFailure::LineTooLong));
        }
        count += 1;
        if count > MAX_HEADERS {
            return Ok(Err(HeaderFailure::TooMany));
        }
        let last = matches!(line.as_slice(), b"\r\n" | b"\n" | b"");
        block.extend_from_slice(&line);
        if last {
            return Ok(Ok(block));
        }
    }
}

/// Lines with their ends kept, split on `\r\n`, `\r` and `\n` only, as the email
/// parser's `readlines` does: `str.splitlines` would also split on `\x0b`, `\x0c`
/// and `\x85` and let a raw client smuggle a header.
fn split_lines_keep(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let end = match c {
            '\r' => match chars.peek() {
                Some((next, '\n')) => {
                    let next = *next;
                    chars.next();
                    next + 1
                }
                _ => at + 1,
            },
            '\n' => at + 1,
            _ => continue,
        };
        lines.push(&text[start..end]);
        start = end;
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// `headerRE = ^(From |[\041-\071\073-\176]*:|[\t ])`.
fn looks_like_header(line: &str) -> bool {
    if line.starts_with("From ") || line.starts_with([' ', '\t']) {
        return true;
    }
    let name_end = line
        .find(|c: char| !matches!(c, '\x21'..='\x39' | '\x3b'..='\x7e'))
        .unwrap_or(line.len());
    line[name_end..].starts_with(':')
}

/// `header_source_parse` of compat32: name, and value with continuation lines kept.
fn source_parse(lines: &[&str]) -> (String, String) {
    let (name, value) = lines[0].split_once(':').unwrap_or((lines[0], ""));
    let mut value = value.trim_start_matches([' ', '\t']).to_string();
    for more in &lines[1..] {
        value.push_str(more);
    }
    (
        name.to_string(),
        value.trim_end_matches(['\r', '\n']).to_string(),
    )
}

/// The headers `email.parser` finds in the block, in order.
fn parse_headers(block: &str) -> Headers {
    let lines: Vec<&str> = split_lines_keep(block)
        .into_iter()
        .take_while(|line| looks_like_header(line))
        .collect();
    let mut pairs = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let count = lines.len();
    for (number, line) in lines.into_iter().enumerate() {
        if line.starts_with([' ', '\t']) {
            if !current.is_empty() {
                current.push(line);
            }
            continue;
        }
        if !current.is_empty() {
            pairs.push(source_parse(&current));
            current.clear();
        }
        if line.starts_with("From ") {
            if number == count - 1 {
                break;
            }
            continue;
        }
        match line.find(':') {
            Some(0) | None => continue,
            Some(_) => current.push(line),
        }
    }
    if !current.is_empty() {
        pairs.push(source_parse(&current));
    }
    Headers { pairs }
}

#[cfg(test)]
mod tests {
    use super::{http_date, parse_headers, read_request, Outcome};
    use std::io::Cursor;

    #[test]
    fn formats_dates_like_email_utils() {
        assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(http_date(1_797_328_800), "Tue, 15 Dec 2026 10:00:00 GMT");
    }

    #[test]
    fn reads_headers_like_the_email_parser() {
        let headers = parse_headers("Host: a\r\n b\r\nHOST: c\r\nx-y:  z \r\n\r\n");
        assert_eq!(headers.get("host"), Some("a\r\n b"));
        assert_eq!(headers.get("X-Y"), Some("z "));
        let stopped = parse_headers("A: 1\r\nbad line\r\nB: 2\r\n\r\n");
        assert_eq!(stopped.get("B"), None);
    }

    #[test]
    fn odd_line_breaks_do_not_start_a_header() {
        for brk in ["\x0b", "\x0c", "\x1c", "\x1d", "\x1e", "\u{85}"] {
            let headers = parse_headers(&format!("X: a{brk}Host: h\r\n\r\n"));
            assert_eq!(headers.get("host"), None, "{brk:?}");
            assert_eq!(headers.get("x"), Some(format!("a{brk}Host: h").as_str()));
        }
    }

    #[test]
    fn answers_a_bad_version_with_a_status_line() {
        let mut out = Vec::new();
        let mut input = Cursor::new(b"GET / HTTP/x\r\n\r\n".to_vec());
        let outcome = read_request(&mut input, &mut out).ok().unwrap();
        assert!(matches!(outcome, Outcome::Finished));
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("HTTP/1.0 400 Bad request version ('HTTP/x')\r\n"));
        assert!(text.contains("<!DOCTYPE HTML>"));
    }

    #[test]
    fn simple_request_does_not_wait_for_headers() {
        let mut input = Cursor::new(b"GET /x\r\nHost: evil\r\n\r\n".to_vec());
        let outcome = read_request(&mut input, Vec::new()).ok().unwrap();
        let Outcome::Request(request) = outcome else {
            panic!("no request")
        };
        assert!(request.simple);
        assert_eq!(request.headers.get("host"), None);
    }
}
