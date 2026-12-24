use crate::argparse::{self, Parsed, Spec, Stop};
use crate::store::state_dir;
use crate::{say, warn, Outcome};
use ctx_guard_common::pyint::PyInt;
use ctx_guard_common::pyjson::{self, py_float_repr, Value};
use ctx_guard_common::pyobj::py_str;
use recall_core::db::{self, Connection};
use recall_core::error::RecallError;
use recall_core::search::{every_session, scope_chunk_count, search};
use recall_core::text::{first_match_position, sanitize, window, Hit};
use std::cmp::Reverse;
use std::time::{SystemTime, UNIX_EPOCH};

const DIM: &str = "\x1b[2m";
const RED: &str = "\x1b[31m";
const NC: &str = "\x1b[0m";

const SEARCH_LIMIT: i64 = 5;
const EXCERPT_CHARS: usize = 500;
const SESSION_LABEL_CHARS: usize = 8;
const REPORT_DAYS: i64 = 7;
const SECONDS_PER_DAY: f64 = 86400.0;

const EVENT_KINDS: [(&str, &str); 4] = [
    ("recall_index", "index runs"),
    ("recall_inject", "injections"),
    ("recall_miss", "misses"),
    ("recall_error", "errors"),
];

fn program() -> String {
    std::env::args().next().unwrap_or_default()
}

fn search_spec() -> Spec {
    Spec {
        prog: format!("{} recall search", program()),
        number_option: "--limit",
        number_name: "LIMIT",
        has_all: true,
        has_words: true,
    }
}

fn report_spec() -> Spec {
    Spec {
        prog: format!("{} recall report", program()),
        number_option: "--days",
        number_name: "DAYS",
        has_all: false,
        has_words: false,
    }
}

fn stopped(spec: &Spec, stop: Stop) -> Outcome {
    match stop {
        Stop::Help => {
            say(argparse::help_text(spec).trim_end_matches('\n'));
            Ok(0)
        }
        Stop::Error(message) => {
            warn(argparse::error_text(spec, &message).trim_end_matches('\n'));
            Ok(2)
        }
    }
}

fn at_least_one(number: Option<PyInt>, default: i64) -> PyInt {
    let value = number.unwrap_or_else(|| PyInt::from_i64(default));
    if value.cmp_i64(1).is_lt() {
        PyInt::from_i64(1)
    } else {
        value
    }
}

fn excerpt_of(hit: &Hit) -> String {
    let text = sanitize(&hit.text);
    let start = first_match_position(&text, &hit.terms, &hit.tokenizer);
    window(&text, start, EXCERPT_CHARS)
}

fn print_hit(number: usize, hit: &Hit) {
    let label: String = hit.session.chars().take(SESSION_LABEL_CHARS).collect();
    let label = sanitize(&label);
    let label = if label.is_empty() {
        "-".to_string()
    } else {
        label
    };
    say(&format!(
        "[{number}] source={} origin={} session={label} score={:.2}",
        sanitize(&hit.source),
        sanitize(&hit.origin),
        hit.score
    ));
    say(&format!("    {}", excerpt_of(hit)));
}

fn failed(error: &RecallError) -> Outcome {
    warn(&format!("{RED}Error: {}: {error}{NC}", error.class_name()));
    Ok(1)
}

fn look_up(
    conn: &Connection,
    query: &str,
    show_all: bool,
    limit: usize,
) -> Result<Option<Vec<Hit>>, RecallError> {
    if scope_chunk_count(conn, &every_session())? == 0 {
        say(&format!("{DIM}The recall index is empty.{NC}"));
        return Ok(None);
    }
    Ok(Some(search(conn, query, limit, !show_all)?))
}

fn search_hits(query: &str, show_all: bool, limit: usize) -> Result<Option<Vec<Hit>>, RecallError> {
    if !db::db_path().exists() {
        say(&format!("{DIM}No recall index yet.{NC}"));
        return Ok(None);
    }
    db::connected(None, |conn| look_up(conn, query, show_all, limit))
}

fn show_hits(hits: &[Hit]) {
    if hits.is_empty() {
        say(&format!("{DIM}No matches.{NC}"));
    }
    for (index, hit) in hits.iter().enumerate() {
        print_hit(index + 1, hit);
    }
}

fn run_search(options: Parsed) -> Outcome {
    let limit = at_least_one(options.number, SEARCH_LIMIT);
    let limit = limit.to_string().parse::<usize>().unwrap_or(usize::MAX);
    match search_hits(&options.words.join(" "), options.show_all, limit) {
        Err(error) => failed(&error),
        Ok(None) => Ok(0),
        Ok(Some(hits)) => {
            show_hits(&hits);
            Ok(0)
        }
    }
}

/// `recall search <query> [--all] [--limit N]`.
pub fn recall_search(args: &[String]) -> Outcome {
    let spec = search_spec();
    match argparse::parse(&spec, args) {
        Ok(options) => run_search(options),
        Err(stop) => stopped(&spec, stop),
    }
}

fn py_split_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((index, c)) = chars.next() {
        if !is_line_break(c) {
            continue;
        }
        let mut end = index + c.len_utf8();
        if c == '\r' && matches!(chars.peek(), Some((_, '\n'))) {
            chars.next();
            end += 1;
        }
        lines.push(&text[start..index]);
        start = end;
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

fn is_line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r'
            | '\x0b'
            | '\x0c'
            | '\x1c'
            | '\x1d'
            | '\x1e'
            | '\u{85}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

fn last_value<'a>(row: &'a Value, key: &str) -> Option<&'a Value> {
    match row {
        Value::Dict(pairs) => pairs.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn number_text(value: Option<&Value>) -> Option<&Value> {
    match value {
        Some(found @ (Value::Int(_) | Value::Float(_))) => Some(found),
        _ => None,
    }
}

fn row_time(row: &Value) -> f64 {
    match number_text(last_value(row, "ts")) {
        Some(Value::Int(digits)) => digits.parse().unwrap_or(0.0),
        Some(Value::Float(number)) => *number,
        _ => 0.0,
    }
}

fn is_recall_row(row: &Value) -> bool {
    matches!(last_value(row, "hook"), Some(Value::Str(name)) if name == "recall")
}

fn now_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

fn log_text() -> Option<String> {
    let path = std::path::Path::new(&state_dir()).join("log.jsonl");
    std::fs::read(path)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn recall_log_rows(days: &PyInt) -> Vec<Value> {
    let cutoff = now_seconds() - days.to_f64().unwrap_or(f64::INFINITY) * SECONDS_PER_DAY;
    let Some(text) = log_text() else {
        return Vec::new();
    };
    py_split_lines(&text)
        .into_iter()
        .filter_map(|line| pyjson::parse(line).ok())
        .filter(|row| is_recall_row(row) && row_time(row) >= cutoff)
        .collect()
}

/// A sum of JSON numbers that stays whole until a fractional number is added, as Python adds them.
#[derive(Clone, Copy)]
enum Total {
    Whole(i128),
    Fractional(f64),
}

impl Total {
    fn plus(self, value: Option<&Value>) -> Total {
        match (self, number_text(value)) {
            (total, None) => total,
            (Total::Whole(sum), Some(Value::Int(digits))) => match digits.parse::<i128>() {
                Ok(number) => Total::Whole(sum + number),
                Err(_) => Total::Fractional(sum as f64 + digits.parse::<f64>().unwrap_or(0.0)),
            },
            (Total::Whole(sum), Some(Value::Float(number))) => {
                Total::Fractional(sum as f64 + number)
            }
            (Total::Fractional(sum), Some(Value::Int(digits))) => {
                Total::Fractional(sum + digits.parse::<f64>().unwrap_or(0.0))
            }
            (Total::Fractional(sum), Some(Value::Float(number))) => Total::Fractional(sum + number),
            (total, Some(_)) => total,
        }
    }

    fn as_f64(self) -> f64 {
        match self {
            Total::Whole(sum) => sum as f64,
            Total::Fractional(sum) => sum,
        }
    }

    fn text(self) -> String {
        match self {
            Total::Whole(sum) => sum.to_string(),
            Total::Fractional(sum) => py_float_repr(sum),
        }
    }

    fn quarter_text(self) -> String {
        match self {
            Total::Whole(sum) => sum.div_euclid(4).to_string(),
            Total::Fractional(sum) => py_float_repr((sum / 4.0).floor()),
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Counts {
    index_runs: usize,
    injections: usize,
    misses: usize,
    errors: usize,
}

impl Counts {
    fn bump(&mut self, kind: &str) {
        match kind {
            "index runs" => self.index_runs += 1,
            "injections" => self.injections += 1,
            "misses" => self.misses += 1,
            _ => self.errors += 1,
        }
    }

    fn all(&self) -> usize {
        self.index_runs + self.injections + self.misses + self.errors
    }
}

struct Tally {
    totals: Counts,
    chunks: Total,
    redactions: Total,
    chars: Total,
    sessions: Vec<(String, Counts)>,
}

fn kind_of(row: &Value) -> Option<&'static str> {
    let Some(Value::Str(event)) = last_value(row, "event") else {
        return None;
    };
    EVENT_KINDS
        .iter()
        .find(|(name, _)| name == event)
        .map(|(_, kind)| *kind)
}

fn session_of(row: &Value) -> String {
    last_value(row, "session_id").map_or_else(|| "-".to_string(), py_str)
}

fn counts_for(sessions: &mut Vec<(String, Counts)>, name: String) -> &mut Counts {
    let position = sessions.iter().position(|(known, _)| *known == name);
    let index = position.unwrap_or_else(|| {
        sessions.push((name, Counts::default()));
        sessions.len() - 1
    });
    &mut sessions[index].1
}

fn add_row(tally: &mut Tally, row: &Value, kind: &str) {
    tally.totals.bump(kind);
    tally.chunks = tally.chunks.plus(last_value(row, "chunks"));
    tally.redactions = tally.redactions.plus(last_value(row, "redactions"));
    tally.chars = tally.chars.plus(last_value(row, "chars"));
    counts_for(&mut tally.sessions, session_of(row)).bump(kind);
}

fn tally_rows(rows: &[Value]) -> Tally {
    let mut tally = Tally {
        totals: Counts::default(),
        chunks: Total::Whole(0),
        redactions: Total::Whole(0),
        chars: Total::Whole(0),
        sessions: Vec::new(),
    };
    for row in rows {
        if let Some(kind) = kind_of(row) {
            add_row(&mut tally, row, kind);
        }
    }
    tally
}

fn hit_rate(totals: &Counts) -> String {
    let shots = totals.injections + totals.misses;
    if shots == 0 {
        return "n/a".to_string();
    }
    format!("{:.0}%", 100.0 * totals.injections as f64 / shots as f64)
}

fn average_chars(tally: &Tally) -> String {
    if tally.totals.injections == 0 {
        return "0".to_string();
    }
    format!(
        "{:.0}",
        tally.chars.as_f64() / tally.totals.injections as f64
    )
}

fn summary_lines(tally: &Tally, days: &PyInt) -> Vec<String> {
    let rows = [
        ("index runs", tally.totals.index_runs.to_string()),
        ("chunks indexed", tally.chunks.text()),
        ("secrets redacted", tally.redactions.text()),
        ("injections", tally.totals.injections.to_string()),
        ("misses", tally.totals.misses.to_string()),
        ("errors", tally.totals.errors.to_string()),
        ("hit rate", hit_rate(&tally.totals)),
        ("avg chars injected", average_chars(tally)),
        ("est. tokens injected", tally.chars.quarter_text()),
    ];
    let mut lines = vec![format!("Recall usage, last {days} days"), String::new()];
    lines.extend(
        rows.iter()
            .map(|(label, value)| format!("  {label:<22}{value}")),
    );
    lines
}

fn pad_left(text: &str, width: usize) -> String {
    format!("{text:>width$}")
}

fn session_lines(sessions: &[(String, Counts)]) -> Vec<String> {
    if sessions.is_empty() {
        return Vec::new();
    }
    let header = format!(
        "  {:<10}{:>7}{:>8}{:>6}{:>7}",
        "session", "index", "inject", "miss", "error"
    );
    let mut ordered: Vec<&(String, Counts)> = sessions.iter().collect();
    ordered.sort_by_key(|(_, counts)| Reverse(counts.all()));
    let mut lines = vec![String::new(), "Per session".to_string(), header];
    for (session, counts) in ordered {
        let name: String = session.chars().take(SESSION_LABEL_CHARS).collect();
        lines.push(format!(
            "  {name:<10}{}{}{}{}",
            pad_left(&counts.index_runs.to_string(), 7),
            pad_left(&counts.injections.to_string(), 8),
            pad_left(&counts.misses.to_string(), 6),
            pad_left(&counts.errors.to_string(), 7),
        ));
    }
    lines
}

fn run_report(options: Parsed) -> Outcome {
    let days = at_least_one(options.number, REPORT_DAYS);
    let tally = tally_rows(&recall_log_rows(&days));
    let mut lines = summary_lines(&tally, &days);
    lines.extend(session_lines(&tally.sessions));
    say(&lines.join("\n"));
    Ok(0)
}

/// `recall report [--days N]`.
pub fn recall_report(args: &[String]) -> Outcome {
    let spec = report_spec();
    match argparse::parse(&spec, args) {
        Ok(options) => run_report(options),
        Err(stop) => stopped(&spec, stop),
    }
}
