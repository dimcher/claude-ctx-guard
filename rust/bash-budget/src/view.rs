//! Cutting one stream down to a head, the error-looking middle lines and a tail, counted in characters.
use regex::Regex;

use crate::config::python_strip;

pub const HEAD: usize = 3000;
pub const TAIL: usize = 2000;
pub const VIEW_CHARS: usize = HEAD + TAIL;
const MAX_HITS: usize = 20;
const HIT_LINE_CHARS: usize = 300;
const LINES_AFTER_HIT: usize = 2;
const MAX_LINES_AFTER: usize = 10;
const AFTER_LINE_CHARS: usize = 200;
const ALERT: &str = r"(?i)\b(error|errors|fail|failed|failure|exception|traceback|fatal|denied|panic|not found|warning)\b";

fn index_of_newline(chars: &[char]) -> Option<usize> {
    chars.iter().position(|c| *c == '\n')
}

fn head_cut(chars: &[char], head: usize) -> usize {
    match chars[head / 2..head].iter().rposition(|c| *c == '\n') {
        Some(at) => head / 2 + at + 1,
        None => head,
    }
}

fn tail_cut(chars: &[char], tail: usize) -> usize {
    let start = chars.len() - tail;
    match index_of_newline(&chars[start..start + tail / 2]) {
        Some(at) => start + at + 1,
        None => start,
    }
}

fn first_chars(text: &str, count: usize) -> String {
    text.chars().take(count).collect()
}

/// Error-looking lines, each with up to `LINES_AFTER_HIT` non-blank lines after it, as note rows.
struct ErrorScan {
    alert: Regex,
    rows: Vec<String>,
    hits: usize,
    after_left: usize,
    following: usize,
}

impl ErrorScan {
    fn new(alert: Regex) -> Self {
        ErrorScan {
            alert,
            rows: Vec::new(),
            hits: 0,
            after_left: MAX_LINES_AFTER,
            following: 0,
        }
    }

    /// Take one middle line; false once a hit past `MAX_HITS` ends the scan.
    fn add(&mut self, line: &str) -> bool {
        if self.alert.is_match(line) {
            return self.add_hit(line);
        }
        if self.following > 0 && self.after_left > 0 && !python_strip(line).is_empty() {
            self.add_after(line);
        } else {
            self.following = 0;
        }
        true
    }

    fn add_hit(&mut self, line: &str) -> bool {
        if self.hits == MAX_HITS {
            return false;
        }
        self.hits += 1;
        self.following = LINES_AFTER_HIT;
        self.rows.push(format!(
            "- {}",
            first_chars(python_strip(line), HIT_LINE_CHARS)
        ));
        true
    }

    fn add_after(&mut self, line: &str) {
        self.following -= 1;
        self.after_left -= 1;
        self.rows.push(format!(
            "  {}",
            first_chars(python_strip(line), AFTER_LINE_CHARS)
        ));
    }
}

fn error_lines(middle: &str) -> Vec<String> {
    let Ok(alert) = Regex::new(ALERT) else {
        return Vec::new();
    };
    let mut scan = ErrorScan::new(alert);
    for line in middle.split('\n') {
        if !scan.add(line) {
            break;
        }
    }
    scan.rows
}

fn cut_note(name: &str, size: usize, head_end: usize, tail_len: usize, path: &str) -> String {
    format!(
        "\n[bash-budget: {} was {} characters. Showing the first {} and last {}. Full output: {}. Grep it or read only the part you need.]\n",
        name, size, head_end, tail_len, path
    )
}

fn hits_note(rows: &[String]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let lines: String = rows.iter().map(|row| format!("{}\n", row)).collect();
    format!(
        "[bash-budget: error-looking lines from the hidden middle, first {} at most, each with up to {} lines after it:]\n{}",
        MAX_HITS, LINES_AFTER_HIT, lines
    )
}

fn collect(chars: &[char]) -> String {
    chars.iter().collect()
}

/// Characters of the view one stream may keep: the smaller stream keeps up to half, the larger gets the rest.
pub fn view_allowance(size: usize, other: usize) -> usize {
    let small_share = size.min(other).min(VIEW_CHARS / 2);
    if size <= other {
        small_share
    } else {
        VIEW_CHARS - small_share
    }
}

pub fn capped_view(text: &str, name: &str, path: &str, allowance: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= allowance {
        return text.to_string();
    }
    let head = allowance * HEAD / VIEW_CHARS;
    let (head_end, tail_start) = (head_cut(&chars, head), tail_cut(&chars, allowance - head));
    let hits = error_lines(&collect(&chars[head_end..tail_start]));
    let note =
        cut_note(name, chars.len(), head_end, chars.len() - tail_start, path) + &hits_note(&hits);
    format!(
        "{}{}\n{}",
        collect(&chars[..head_end]),
        note,
        collect(&chars[tail_start..])
    )
}
