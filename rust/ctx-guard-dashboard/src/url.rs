use crate::Crash;
use std::net::{Ipv4Addr, Ipv6Addr};

/// The path and query `urllib.parse.urlsplit` finds in a request target.
pub struct Split {
    pub path: String,
    pub query: String,
}

const SCHEME_CHARS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789+-.";

/// `urlsplit(url)` as Python 3.13 does it; `Err` where it raises `ValueError`.
pub fn urlsplit(url: &str) -> Result<Split, Crash> {
    let trimmed = url.trim_start_matches(|c: char| c <= ' ');
    let mut url: String = trimmed
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect();
    url = strip_scheme(url);
    if url.starts_with("//") {
        let (netloc, rest) = split_netloc(&url);
        check_netloc(&netloc)?;
        url = rest;
    }
    if let Some(at) = url.find('#') {
        url.truncate(at);
    }
    let (path, query) = match url.find('?') {
        Some(at) => (url[..at].to_string(), url[at + 1..].to_string()),
        None => (url, String::new()),
    };
    Ok(Split { path, query })
}

fn strip_scheme(url: String) -> String {
    let Some(colon) = url.find(':') else {
        return url;
    };
    let first = url.chars().next();
    let starts_alpha = first.is_some_and(|c| c.is_ascii_alphabetic());
    if colon == 0 || !starts_alpha || !url[..colon].chars().all(|c| SCHEME_CHARS.contains(c)) {
        return url;
    }
    url[colon + 1..].to_string()
}

fn split_netloc(url: &str) -> (String, String) {
    let rest = &url[2..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    (rest[..end].to_string(), rest[end..].to_string())
}

fn check_netloc(netloc: &str) -> Result<(), Crash> {
    let open = netloc.contains('[');
    let close = netloc.contains(']');
    if open != close {
        return Err(Crash);
    }
    if open {
        let after = netloc.split_once('[').map_or("", |(_, rest)| rest);
        let host = after.split_once(']').map_or(after, |(host, _)| host);
        check_bracketed_host(host)?;
    }
    Ok(())
}

fn check_bracketed_host(host: &str) -> Result<(), Crash> {
    if let Some(rest) = host.strip_prefix('v') {
        return check_ipvfuture(rest);
    }
    if host.parse::<Ipv4Addr>().is_ok() {
        return Err(Crash);
    }
    let address = match host.split_once('%') {
        Some((address, scope)) if !scope.is_empty() && !scope.contains('%') => address,
        Some(_) => return Err(Crash),
        None => host,
    };
    address.parse::<Ipv6Addr>().map(|_| ()).map_err(|_| Crash)
}

fn check_ipvfuture(rest: &str) -> Result<(), Crash> {
    let Some((version, tail)) = rest.split_once('.') else {
        return Err(Crash);
    };
    let hex = !version.is_empty() && version.chars().all(|c| c.is_ascii_hexdigit());
    if hex && !tail.is_empty() && !tail.contains('\n') {
        Ok(())
    } else {
        Err(Crash)
    }
}

/// `urllib.parse.unquote(text)` with UTF-8 and `errors="replace"`.
pub fn unquote(text: &str) -> String {
    if !text.contains('%') {
        return text.to_string();
    }
    let mut out = String::new();
    let mut ascii_run = String::new();
    for c in text.chars() {
        if c.is_ascii() {
            ascii_run.push(c);
            continue;
        }
        out.push_str(&unquote_ascii(&ascii_run));
        ascii_run.clear();
        out.push(c);
    }
    out.push_str(&unquote_ascii(&ascii_run));
    out
}

fn unquote_ascii(run: &str) -> String {
    let bytes = run.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let pair = bytes.get(at + 1..at + 3).and_then(hex_pair);
        match (bytes[at], pair) {
            (b'%', Some(byte)) => {
                decoded.push(byte);
                at += 3;
            }
            (byte, _) => {
                decoded.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn hex_pair(pair: &[u8]) -> Option<u8> {
    let text = std::str::from_utf8(pair).ok()?;
    if !text.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u8::from_str_radix(text, 16).ok()
}

/// The first `days` value `parse_qs(query)` finds.
fn first_days_value(query: &str) -> Option<String> {
    for part in query.split('&') {
        let Some((name, value)) = part.split_once('=') else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        if unquote(&name.replace('+', " ")) == "days" {
            return Some(unquote(&value.replace('+', " ")));
        }
    }
    None
}

const MAX_FILTER_DAYS: u64 = 3650;
const INT_MAX_STR_DIGITS: usize = 4300;

/// `parse_days`: ASCII digits only, capped at 3650; longer than 4300 digits `int()` raises.
pub fn parse_days(query: &str) -> Result<u64, Crash> {
    let Some(value) = first_days_value(query) else {
        return Ok(0);
    };
    if value.is_empty() || !value.chars().all(|c| c.is_ascii_digit()) {
        return Ok(0);
    }
    if value.len() > INT_MAX_STR_DIGITS {
        return Err(Crash);
    }
    let significant = value.trim_start_matches('0');
    if significant.len() > 4 {
        return Ok(MAX_FILTER_DAYS);
    }
    Ok(significant.parse::<u64>().unwrap_or(0).min(MAX_FILTER_DAYS))
}

#[cfg(test)]
mod tests {
    use super::{parse_days, unquote, urlsplit};

    #[test]
    fn splits_path_and_query() {
        let split = urlsplit("/api/stats?days=7#x").ok().unwrap();
        assert_eq!(split.path, "/api/stats");
        assert_eq!(split.query, "days=7");
        let absolute = urlsplit("http://host/api/live?days=1").ok().unwrap();
        assert_eq!(absolute.path, "/api/live");
        assert!(urlsplit("//[::1/x").is_err());
        assert!(urlsplit("//[1.2.3.4]/x").is_err());
    }

    #[test]
    fn reads_days_like_parse_qs() {
        assert_eq!(parse_days("days=7").ok(), Some(7));
        assert_eq!(parse_days("d%61ys=%31%32").ok(), Some(12));
        assert_eq!(parse_days("days=&days=5").ok(), Some(5));
        assert_eq!(parse_days("days=99999").ok(), Some(3650));
        assert_eq!(parse_days("days=-1").ok(), Some(0));
        assert!(parse_days(&format!("days={}", "1".repeat(4301))).is_err());
        assert_eq!(unquote("a%zz%41"), "a%zzA");
    }
}
