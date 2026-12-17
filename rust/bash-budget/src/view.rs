//! Cutting one stream down to a head, the error-looking middle lines and a tail, counted in characters.
use regex::Regex;

use crate::config::python_strip;

pub const HEAD: usize = 3000;
pub const TAIL: usize = 2000;
pub const VIEW_CHARS: usize = HEAD + TAIL;
const MAX_HITS: usize = 20;
const HIT_LINE_CHARS: usize = 300;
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

fn error_lines(middle: &str) -> Vec<String> {
    let Ok(alert) = Regex::new(ALERT) else {
        return Vec::new();
    };
    middle
        .split('\n')
        .filter(|line| alert.is_match(line))
        .map(|line| first_chars(python_strip(line), HIT_LINE_CHARS))
        .take(MAX_HITS)
        .collect()
}

fn cut_note(name: &str, size: usize, head_end: usize, tail_len: usize, path: &str) -> String {
    format!(
        "\n[bash-budget: {} was {} characters. Showing the first {} and last {}. Full output: {}. Grep it or read only the part you need.]\n",
        name, size, head_end, tail_len, path
    )
}

fn hits_note(hits: &[String]) -> String {
    if hits.is_empty() {
        return String::new();
    }
    let lines: String = hits.iter().map(|hit| format!("- {}\n", hit)).collect();
    format!(
        "[bash-budget: error-looking lines from the hidden middle, first {} at most:]\n{}",
        MAX_HITS, lines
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
