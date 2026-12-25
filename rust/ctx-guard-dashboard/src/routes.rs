use crate::config::{config_view, update_config, validate_updates};
use crate::http::{Reply, Request};
use crate::info::info_value;
use crate::jsonl::{options, parse_line, validate_path, LOG_LINE_DEPTH, SURROGATE_BASE};
use crate::live::Store;
use crate::output::{compact, indented};
use crate::pytext::{crt_error, py_int, py_strip};
use crate::url::{parse_days, urlsplit};
use crate::Crash;
use ctx_guard_common::pyjson::{parse_with, ParseError, Value};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, UNIX_EPOCH};

const ALLOWED_PATHS: [&str; 11] = [
    "/",
    "/index.html",
    "/main.js",
    "/dist/main.js",
    "/vendor/chart.umd.js",
    "/api/stats",
    "/api/timeline",
    "/api/live",
    "/api/config",
    "/api/info",
    "/api/about",
];

const SECURITY_HEADERS: [(&str, &str); 4] = [
    ("X-Content-Type-Options", "nosniff"),
    ("X-Frame-Options", "DENY"),
    ("Referrer-Policy", "no-referrer"),
    (
        "Content-Security-Policy",
        "default-src 'self'; script-src 'self' https://cdn.jsdelivr.net; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'",
    ),
];

const MAX_BODY_BYTES: i64 = 64 * 1024;
const SSE_INTERVAL: Duration = Duration::from_secs(5);

/// What every request handler shares.
pub struct App {
    pub port: u16,
    pub dashboard_dir: PathBuf,
    pub started_at: f64,
    pub store: Mutex<Store>,
    pub shutdown: &'static AtomicBool,
    /// `~/.claude/scripts/VERSION`, rewritten by install.sh and update.sh.
    pub version_file: PathBuf,
    /// Wall-clock epoch seconds when this server process started.
    pub started_epoch: f64,
}

/// Why a handler stopped early: the connection closes either way.
pub enum Stop {
    Crash,
    Io,
}

impl From<Crash> for Stop {
    fn from(_: Crash) -> Stop {
        Stop::Crash
    }
}

impl From<io::Error> for Stop {
    fn from(_: io::Error) -> Stop {
        Stop::Io
    }
}

type Handled = Result<(), Stop>;

impl App {
    /// The shared state; a handler that panicked while holding it leaves it usable.
    pub fn store(&self) -> MutexGuard<'_, Store> {
        self.store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn phrase(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        _ => "Internal Server Error",
    }
}

struct Handler<'a, W: Write> {
    app: &'a App,
    request: &'a Request,
    out: W,
}

impl<W: Write> Handler<'_, W> {
    fn reply(&mut self) -> Reply<&mut W> {
        Reply::new(&mut self.out, !self.request.simple)
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.request.headers.get(name)
    }

    fn allowed_host(&self, value: &str) -> bool {
        let lower = value.to_ascii_lowercase();
        let port = self.app.port;
        lower == format!("127.0.0.1:{port}") || lower == format!("localhost:{port}")
    }

    fn allowed_origin(&self, value: &str) -> bool {
        let lower = value.to_ascii_lowercase();
        let port = self.app.port;
        lower == format!("http://127.0.0.1:{port}") || lower == format!("http://localhost:{port}")
    }

    fn host_is_local(&self) -> bool {
        self.allowed_host(self.header("Host").unwrap_or(""))
    }

    fn origin_is_local(&self) -> bool {
        self.header("Origin").is_none_or(|o| self.allowed_origin(o))
    }

    fn cors_origin(&self) -> Option<String> {
        let origin = self.header("Origin").unwrap_or("");
        self.allowed_origin(origin).then(|| origin.to_string())
    }

    /// `_send_error`: a plain-text message; one that holds a lone surrogate cannot be encoded.
    fn send_error(&mut self, code: u16, message: &str) -> Handled {
        if message.chars().any(|c| c as u32 >= SURROGATE_BASE) {
            return Err(Stop::Crash);
        }
        let body = message.as_bytes();
        let mut reply = self.reply();
        reply.status(code, phrase(code));
        reply.header("Content-Type", "text/plain; charset=utf-8");
        security(&mut reply);
        reply.header("Content-Length", &body.len().to_string());
        reply.end_headers()?;
        reply.body(body)?;
        Ok(())
    }

    fn send_file(&mut self, content: &[u8], content_type: &str) -> Handled {
        let mut reply = self.reply();
        reply.status(200, "OK");
        reply.header("Content-Type", content_type);
        reply.header("Content-Length", &content.len().to_string());
        reply.header("Cache-Control", "no-cache");
        security(&mut reply);
        reply.end_headers()?;
        reply.body(content)?;
        Ok(())
    }

    fn serve_json(&mut self, data: &Value) -> Handled {
        let content = indented(data)?;
        let cors = self.cors_origin();
        let mut reply = self.reply();
        reply.status(200, "OK");
        reply.header("Content-Type", "application/json; charset=utf-8");
        if let Some(origin) = cors {
            reply.header("Access-Control-Allow-Origin", &origin);
        }
        reply.header("Content-Length", &content.len().to_string());
        reply.header("Cache-Control", "no-store");
        security(&mut reply);
        reply.end_headers()?;
        reply.body(content.as_bytes())?;
        Ok(())
    }

    fn serve_info(&mut self) -> Handled {
        let state_dir = self.app.store().state_dir().to_path_buf();
        let info = info_value(self.app.port, self.app.started_at, &state_dir);
        self.serve_json(&info)
    }

    fn serve_dashboard(&mut self) -> Handled {
        let html = self.app.dashboard_dir.join("index.html");
        if std::fs::metadata(&html).is_err() {
            return self.send_error(404, "Dashboard HTML not found");
        }
        match std::fs::read(&html) {
            Ok(content) => self.send_file(&content, "text/html; charset=utf-8"),
            Err(error) => {
                let message = format!("Failed to read dashboard: {}", crt_error(&error, &html));
                self.send_error(500, &message)
            }
        }
    }

    fn serve_main_js(&mut self) -> Handled {
        let dist = self.app.dashboard_dir.join("dist");
        let Some(resolved) = validate_path(&dist.join("main.js"), &dist) else {
            return self.send_error(404, "main.js not found");
        };
        match std::fs::read(&resolved) {
            Ok(content) => self.send_file(&content, "application/javascript; charset=utf-8"),
            Err(error) => {
                let message = format!("Failed to read main.js: {}", crt_error(&error, &resolved));
                self.send_error(500, &message)
            }
        }
    }

    fn serve_chart_js(&mut self) -> Handled {
        let vendor = self.app.dashboard_dir.join("vendor");
        let Some(resolved) = validate_path(&vendor.join("chart.umd.js"), &vendor) else {
            return self.send_error(404, "chart.umd.js not found");
        };
        match std::fs::read(&resolved) {
            Ok(content) => self.send_file(&content, "application/javascript; charset=utf-8"),
            Err(error) => {
                let message = format!(
                    "Failed to read chart.umd.js: {}",
                    crt_error(&error, &resolved)
                );
                self.send_error(500, &message)
            }
        }
    }

    fn live_data(&self, days: u64) -> Result<(Value, Value), Crash> {
        self.app.store().live_data(days)
    }

    fn serve_sse(&mut self, days: u64) -> Handled {
        let cors = self.cors_origin();
        let mut reply = self.reply();
        reply.status(200, "OK");
        reply.header("Content-Type", "text/event-stream; charset=utf-8");
        reply.header("Cache-Control", "no-cache, no-store");
        if let Some(origin) = cors {
            reply.header("Access-Control-Allow-Origin", &origin);
        }
        reply.header("Connection", "keep-alive");
        reply.header("X-Accel-Buffering", "no");
        security(&mut reply);
        reply.end_headers()?;
        while !self.app.shutdown.load(Ordering::SeqCst) {
            let (stats, timeline) = self.live_data(days)?;
            let payload = compact(&Value::Dict(vec![
                ("stats".to_string(), stats),
                ("timeline".to_string(), timeline),
            ]))?;
            self.out
                .write_all(format!("data: {payload}\n\n").as_bytes())?;
            self.out.flush()?;
            self.wait_for_next_tick();
        }
        Ok(())
    }

    fn wait_for_next_tick(&self) {
        let started = Instant::now();
        while started.elapsed() < SSE_INTERVAL && !self.app.shutdown.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// `compute_about()` of dashboard/server.py: local install and release facts.
    fn serve_about(&mut self) -> Handled {
        let version_file = self.app.version_file.clone();
        let state_dir = {
            let store = self.app.store();
            store.paths().dir.clone()
        };
        let started_epoch = self.app.started_epoch;
        let version = std::fs::read_to_string(&version_file)
            .ok()
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());
        let last_updated = mtime_epoch(&version_file);
        let mut installed_at = first_logged_ts(&state_dir.join("log.jsonl"));
        if installed_at.is_none() {
            installed_at = mtime_epoch(&state_dir);
        }
        let now = ctx_guard_common::now_secs();
        let uptime = ((now - started_epoch) * 10.0).round() / 10.0;

        let mut pairs: Vec<(String, Value)> = vec![
            (
                "version".to_string(),
                match &version {
                    Some(text) => Value::Str(text.clone()),
                    None => Value::Null,
                },
            ),
            (
                "repository".to_string(),
                Value::Str("https://github.com/dimcher/context-guard".to_string()),
            ),
            (
                "changelog_url".to_string(),
                Value::Str(
                    "https://github.com/dimcher/context-guard/blob/main/CHANGELOG.md".to_string(),
                ),
            ),
            ("installed_at".to_string(), epoch_value(installed_at)),
            ("last_updated".to_string(), epoch_value(last_updated)),
            (
                "state_dir".to_string(),
                Value::Str(state_dir.to_string_lossy().into_owned()),
            ),
            (
                "server".to_string(),
                Value::Dict(vec![
                    ("started_at".to_string(), Value::Float(started_epoch)),
                    ("uptime_seconds".to_string(), Value::Float(uptime)),
                ]),
            ),
            ("generated_at".to_string(), Value::Float(now)),
        ];
        if let Some(text) = &version {
            pairs.push((
                "release_url".to_string(),
                Value::Str(format!(
                    "https://github.com/dimcher/context-guard/releases/tag/{text}"
                )),
            ));
        }
        self.serve_json(&Value::Dict(pairs))
    }

    fn serve_config_get(&mut self) -> Handled {
        let module = self.module_path();
        if let Err(error) = std::fs::read(&module) {
            let message = format!(
                "Failed to load config module: {}",
                crt_error(&error, &module)
            );
            return self.send_error(500, &message);
        }
        let view = { config_view(self.app.store().paths())? };
        self.serve_json(&view)
    }

    fn module_path(&self) -> PathBuf {
        self.app.store().module_path().to_path_buf()
    }

    fn do_get(&mut self) -> Handled {
        let split = urlsplit(&self.request.path)?;
        let days = parse_days(&split.query)?;
        if !self.host_is_local() {
            return self.send_error(403, "Forbidden host");
        }
        match split.path.as_str() {
            path if !ALLOWED_PATHS.contains(&path) => self.send_error(404, "Not found"),
            "/" | "/index.html" => self.serve_dashboard(),
            "/main.js" | "/dist/main.js" => self.serve_main_js(),
            "/vendor/chart.umd.js" => self.serve_chart_js(),
            "/api/stats" => {
                let (stats, _) = self.live_data(days)?;
                self.serve_json(&stats)
            }
            "/api/timeline" => {
                let (_, timeline) = self.live_data(days)?;
                self.serve_json(&timeline)
            }
            "/api/config" => self.serve_config_get(),
            "/api/info" => self.serve_info(),
            "/api/about" => self.serve_about(),
            _ => self.serve_sse(days),
        }
    }
}

fn security<W: Write>(reply: &mut Reply<W>) {
    for (name, value) in SECURITY_HEADERS {
        reply.header(name, value);
    }
}

/// `path.stat().st_mtime` as epoch seconds; `None` where Python's OSError lands.
fn mtime_epoch(path: &Path) -> Option<f64> {
    std::fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|since| since.as_secs_f64())
}

/// An epoch as the JSON number Python would send: float, or `null`.
fn epoch_value(epoch: Option<f64>) -> Value {
    match epoch {
        Some(seconds) => Value::Float(seconds),
        None => Value::Null,
    }
}

/// The `ts` of the first well-formed log line, read without loading the whole
/// file; `None` when the file is missing, the first line is unusable, or the
/// line holds no numeric ts (Python's `isinstance(ts, (int, float))`).
fn first_logged_ts(log_path: &Path) -> Option<f64> {
    let file = std::fs::File::open(log_path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let mut line = String::new();
    // Log lines are small; the cap only stops a pathological single line.
    if reader.by_ref().take(1 << 20).read_line(&mut line).is_err() {
        return None;
    }
    let parsed = parse_line(line.as_bytes(), LOG_LINE_DEPTH).ok().flatten()?;
    let ts = match &parsed {
        Value::Dict(_) => parsed.get("ts"),
        _ => None,
    }?;
    match ts {
        Value::Float(number) => Some(*number),
        Value::Int(digits) => digits.parse::<f64>().ok(),
        _ => None, // bool, str, containers: not isinstance(ts, (int, float))
    }
}

/// `decode()` failing on the request body: Python's message for the first bad byte.
fn utf8_error(bytes: &[u8], error: std::str::Utf8Error) -> String {
    let start = error.valid_up_to();
    let first = bytes[start];
    let (end, reason) = match error.error_len() {
        Some(1) if !(0xC2..=0xF4).contains(&first) => (start + 1, "invalid start byte"),
        Some(length) => (start + length, "invalid continuation byte"),
        None => (bytes.len(), "unexpected end of data"),
    };
    if end - start == 1 {
        format!("'utf-8' codec can't decode byte 0x{first:02x} in position {start}: {reason}")
    } else {
        format!(
            "'utf-8' codec can't decode bytes in position {start}-{}: {reason}",
            end - 1
        )
    }
}

/// `int(text)` for a Content-Length value; `None` where Python raises `ValueError`.
fn content_length(text: &str) -> Option<crate::bigint::BigInt> {
    py_int(text)
}

/// The JSON body of a POST: `Ok(Err(message))` for a 400 answer.
fn read_body<R: BufRead>(reader: &mut R, length: usize) -> Result<Result<Value, String>, Stop> {
    let mut body = Vec::new();
    reader.take(length as u64).read_to_end(&mut body)?;
    let text = match std::str::from_utf8(&body) {
        Ok(text) => text,
        Err(error) => return Ok(Err(format!("Invalid JSON: {}", utf8_error(&body, error)))),
    };
    match parse_with(text, options(crate::jsonl::LOG_LINE_DEPTH, true)) {
        Ok(parsed) => Ok(Ok(parsed.value)),
        Err(ParseError::Syntax(message)) => Ok(Err(format!("Invalid JSON: {message}"))),
        Err(ParseError::Depth(_)) => Err(Stop::Crash),
    }
}

impl<W: Write> Handler<'_, W> {
    fn content_type_is_json(&self) -> bool {
        let value = self.header("Content-Type").unwrap_or("");
        let media = value.split(';').next().unwrap_or("");
        py_strip(media).to_lowercase() == "application/json"
    }

    fn serve_config_post<R: BufRead>(&mut self, reader: &mut R) -> Handled {
        if !self.content_type_is_json() {
            return self.send_error(415, "Content-Type must be application/json");
        }
        let Some(length) = content_length(self.header("Content-Length").unwrap_or("0")) else {
            return self.send_error(400, "Invalid Content-Length");
        };
        if length.is_negative() || length.is_zero() {
            return self.send_error(400, "Empty request body");
        }
        if length > crate::bigint::BigInt::from_i64(MAX_BODY_BYTES) {
            return self.send_error(413, "Request body too large");
        }
        let length = length.to_i64().ok_or(Stop::Crash)? as usize;
        let data = match read_body(reader, length)? {
            Ok(data) => data,
            Err(message) => return self.send_error(400, &message),
        };
        let Value::Dict(pairs) = data else {
            return self.send_error(400, "Request body must be a JSON object");
        };
        let module = self.module_path();
        if let Err(error) = std::fs::read(&module) {
            let message = format!(
                "Failed to load config module: {}",
                crt_error(&error, &module)
            );
            return self.send_error(500, &message);
        }
        let validated = match validate_updates(&pairs) {
            Ok(validated) => validated,
            Err(errors) => return self.send_error(400, &errors.join("; ")),
        };
        let keys: Vec<Value> = validated
            .iter()
            .map(|(k, _)| Value::Str(k.clone()))
            .collect();
        let written = { update_config(self.app.store().paths(), validated) };
        if let Err(message) = written {
            return self.send_error(500, &format!("Failed to write config: {message}"));
        }
        self.serve_json(&Value::Dict(vec![
            ("status".to_string(), Value::Str("ok".to_string())),
            ("updated".to_string(), Value::List(keys)),
        ]))
    }

    fn do_post<R: BufRead>(&mut self, reader: &mut R) -> Handled {
        let path = self
            .request
            .path
            .split('?')
            .next()
            .unwrap_or("")
            .to_string();
        if !(self.host_is_local() && self.origin_is_local()) {
            return self.send_error(403, "Forbidden origin");
        }
        if path == "/api/config" {
            self.serve_config_post(reader)
        } else {
            self.send_error(405, "Method not allowed")
        }
    }
}

/// Runs the `do_GET` or `do_POST` of one request; any other method gets a 501 page.
pub fn dispatch<R: BufRead, W: Write>(
    app: &App,
    request: &Request,
    reader: &mut R,
    out: W,
) -> Handled {
    let mut handler = Handler { app, request, out };
    match request.command.as_str() {
        "GET" => handler.do_get(),
        "POST" => handler.do_post(reader),
        command => {
            let message = format!("Unsupported method ({})", crate::pytext::py_repr(command));
            let with_body = command != "HEAD";
            crate::http::send_error(
                &mut handler.out,
                !request.simple,
                with_body,
                501,
                &message,
                None,
            )?;
            Ok(())
        }
    }
}

/// The module the Python server loads its settings code from.
pub fn module_path(dashboard_dir: &Path) -> PathBuf {
    dashboard_dir
        .parent()
        .unwrap_or(dashboard_dir)
        .join("hooks")
        .join("ctx_guard_config.py")
}

#[cfg(test)]
mod tests {
    use super::utf8_error;

    fn message(bytes: &[u8]) -> String {
        let error = std::str::from_utf8(bytes).err().unwrap();
        utf8_error(bytes, error)
    }

    #[test]
    fn words_decode_errors_like_python() {
        assert_eq!(
            message(b"{\xff}"),
            "'utf-8' codec can't decode byte 0xff in position 1: invalid start byte"
        );
        assert_eq!(
            message(b"\xe2\x82A"),
            "'utf-8' codec can't decode bytes in position 0-1: invalid continuation byte"
        );
        assert_eq!(
            message(b"ab\xe2\x82"),
            "'utf-8' codec can't decode bytes in position 2-3: unexpected end of data"
        );
        assert_eq!(
            message(b"\xed\xa0\x80"),
            "'utf-8' codec can't decode byte 0xed in position 0: invalid continuation byte"
        );
        assert_eq!(
            message(b"a\xe2"),
            "'utf-8' codec can't decode byte 0xe2 in position 1: unexpected end of data"
        );
    }
}
