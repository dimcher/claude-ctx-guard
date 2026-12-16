use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(2);

/// A reply `urlopen` hands back instead of raising: status below 300.
pub struct Reply {
    pub status: u16,
    stream: TcpStream,
    head_rest: Vec<u8>,
    headers: Vec<(String, String)>,
}

fn connect(port: u16) -> Option<TcpStream> {
    let addresses = ("localhost", port).to_socket_addrs().ok()?;
    addresses
        .into_iter()
        .find_map(|address| TcpStream::connect_timeout(&address, TIMEOUT).ok())
}

fn request_text(port: u16, path: &str) -> String {
    format!(
        "GET {path} HTTP/1.1\r\nAccept-Encoding: identity\r\nHost: localhost:{port}\r\nUser-Agent: Python-urllib/3.13\r\nConnection: close\r\n\r\n"
    )
}

fn header_end(bytes: &[u8]) -> Option<(usize, usize)> {
    if let Some(at) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
        return Some((at, at + 4));
    }
    bytes
        .windows(2)
        .position(|w| w == b"\n\n")
        .map(|at| (at, at + 2))
}

fn read_head(stream: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some((end, body)) = header_end(&bytes) {
            let head = String::from_utf8_lossy(&bytes[..end]).into_owned();
            return Some((head, bytes[body..].to_vec()));
        }
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 || bytes.len() > 65536 {
            return None;
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
}

fn status_code(line: &str) -> Option<u16> {
    let mut words = line.split_whitespace();
    if !words.next()?.starts_with("HTTP/") {
        return None;
    }
    let code: u16 = words.next()?.parse().ok()?;
    (100..1000).contains(&code).then_some(code)
}

fn parse_headers(lines: std::str::Lines<'_>) -> Vec<(String, String)> {
    lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect()
}

/// `urlopen(Request(url, method="GET"), timeout=2)` on localhost: `None` where urllib raises,
/// which is any failure to connect or read, and any status of 300 or more.
pub fn get(port: i64, path: &str) -> Option<Reply> {
    let port = u16::try_from(port).ok()?;
    let mut stream = connect(port)?;
    stream.set_read_timeout(Some(TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(TIMEOUT)).ok()?;
    stream.write_all(request_text(port, path).as_bytes()).ok()?;
    let (head, head_rest) = read_head(&mut stream)?;
    let mut lines = head.lines();
    let status = status_code(lines.next()?)?;
    if status >= 300 {
        return None;
    }
    Some(Reply {
        status,
        stream,
        head_rest,
        headers: parse_headers(lines),
    })
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn read_to_end(&mut self) -> Option<Vec<u8>> {
        let mut bytes = std::mem::take(&mut self.head_rest);
        self.stream.read_to_end(&mut bytes).ok()?;
        Some(bytes)
    }

    /// `resp.read()`: the whole body, or `None` where http.client raises.
    pub fn body(mut self) -> Option<Vec<u8>> {
        if matches!(self.status, 204 | 304) || (100..200).contains(&self.status) {
            return Some(Vec::new());
        }
        let chunked = self
            .header("transfer-encoding")
            .is_some_and(|v| v.eq_ignore_ascii_case("chunked"));
        let length = self.header("content-length").map(str::to_string);
        let raw = self.read_to_end()?;
        if chunked {
            return dechunk(&raw);
        }
        match length {
            Some(text) => {
                let wanted: usize = text.parse().ok()?;
                (raw.len() >= wanted).then(|| raw[..wanted].to_vec())
            }
            None => Some(raw),
        }
    }
}

fn dechunk(mut raw: &[u8]) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line_end = raw.windows(2).position(|w| w == b"\r\n")?;
        let size_text = String::from_utf8_lossy(&raw[..line_end]);
        let size_text = size_text.split(';').next().unwrap_or("").trim().to_string();
        let size = usize::from_str_radix(&size_text, 16).ok()?;
        raw = &raw[line_end + 2..];
        if size == 0 {
            return Some(body);
        }
        body.extend_from_slice(raw.get(..size)?);
        raw = raw.get(size + 2..)?;
    }
}

#[cfg(test)]
mod tests {
    use super::{dechunk, status_code};

    #[test]
    fn reads_status_lines() {
        assert_eq!(status_code("HTTP/1.1 200 OK"), Some(200));
        assert_eq!(status_code("HTTP/1.0 404"), Some(404));
        assert_eq!(status_code("SSH-2.0"), None);
    }

    #[test]
    fn joins_chunks() {
        assert_eq!(
            dechunk(b"3\r\nabc\r\n2;x=1\r\nde\r\n0\r\n\r\n"),
            Some(b"abcde".to_vec())
        );
        assert_eq!(dechunk(b"5\r\nab"), None);
    }
}
