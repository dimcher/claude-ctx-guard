//! A JSON reader and writer that behave like Python's `json` module: same error text, same key
//! order, big ints kept as digits, `NaN`/`Infinity` accepted, float text like `repr`.
//! Positions are counted in code points, as Python counts them.

use std::cell::Cell;
use std::collections::HashMap;

const MAX_DEPTH: usize = 9998;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(String),
    Float(f64),
    Str(String),
    List(Vec<Value>),
    Dict(Vec<(String, Value)>),
}

pub enum ParseError {
    Syntax(String),
    Depth(String),
}

enum Fail {
    Stop(usize),
    Error(ParseError),
}

type Scan = Result<(Value, usize), Fail>;

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Dict(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(flag) => *flag,
            Value::Int(digits) => digits != "0",
            Value::Float(number) => *number != 0.0,
            Value::Str(text) => !text.is_empty(),
            Value::List(items) => !items.is_empty(),
            Value::Dict(pairs) => !pairs.is_empty(),
        }
    }

    pub fn python_type(&self) -> &'static str {
        match self {
            Value::Null => "NoneType",
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::Float(_) => "float",
            Value::Str(_) => "str",
            Value::List(_) => "list",
            Value::Dict(_) => "dict",
        }
    }
}

const DEEP_NESTING_HINT: usize = 500;
const DEEP_PARSE_STACK: usize = 256 * 1024 * 1024;

fn may_nest_deeply(text: &str) -> bool {
    text.bytes()
        .filter(|byte| matches!(byte, b'[' | b'{'))
        .count()
        > DEEP_NESTING_HINT
}

/// How [`parse_with`] reads what plain [`parse`] does not keep.
#[derive(Clone, Copy, Default)]
pub struct ParseOptions {
    /// A lone surrogate escape (`\ud800`) is read as `base + (code - 0xD800)`, so it stays
    /// distinct from every other text. Without a base it becomes U+FFFD.
    pub surrogate_base: Option<u32>,
    /// Python's `sys.get_int_max_str_digits()`: a longer integer fails like `int()` does.
    pub int_max_str_digits: Option<usize>,
    /// How many containers may nest before Python's `RecursionError`; the default is 9998.
    pub max_depth: Option<usize>,
    /// `parse_constant` that raises: `NaN`, `Infinity` and `-Infinity` fail with `"NaN is not allowed"`.
    pub reject_constants: bool,
}

pub struct Parsed {
    pub value: Value,
    pub lone_surrogates: usize,
}

/// The limit Python 3.11+ puts on converting decimal text to `int`.
pub const PY_INT_MAX_STR_DIGITS: usize = 4300;

pub fn parse(text: &str) -> Result<Value, ParseError> {
    parse_with(text, ParseOptions::default()).map(|parsed| parsed.value)
}

/// Nesting up to MAX_DEPTH needs more stack than the 8 MB main thread safely has, so input with
/// many brackets is parsed on a thread with a large stack. Most input never takes this path.
pub fn parse_with(text: &str, options: ParseOptions) -> Result<Parsed, ParseError> {
    if !may_nest_deeply(text) {
        return parse_here(text, options);
    }
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(DEEP_PARSE_STACK)
            .spawn_scoped(scope, || parse_here(text, options))
            .map_or_else(
                |_| parse_here(text, options),
                |worker| worker.join().unwrap_or_else(|_| parse_here(text, options)),
            )
    })
}

fn parse_here(text: &str, options: ParseOptions) -> Result<Parsed, ParseError> {
    let chars: Vec<char> = text.chars().collect();
    if chars.first() == Some(&'\u{feff}') {
        return Err(syntax(
            &chars,
            "Unexpected UTF-8 BOM (decode using utf-8-sig)",
            0,
        ));
    }
    let mut parser = Parser {
        chars: &chars,
        depth: 0,
        options,
        lone_surrogates: Cell::new(0),
    };
    let value = parser.document()?;
    Ok(Parsed {
        value,
        lone_surrogates: parser.lone_surrogates.get(),
    })
}

pub fn dumps(value: &Value, ensure_ascii: bool) -> String {
    let mut out = String::new();
    write_value(&mut out, value, ensure_ascii);
    out
}

/// Converts a serde value, keeping key order (serde_json's `preserve_order` feature is on).
pub fn from_serde(value: &serde_json::Value) -> Value {
    match value {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(flag) => Value::Bool(*flag),
        serde_json::Value::Number(number) => number_from_serde(number),
        serde_json::Value::String(text) => Value::Str(text.clone()),
        serde_json::Value::Array(items) => Value::List(items.iter().map(from_serde).collect()),
        serde_json::Value::Object(map) => Value::Dict(
            map.iter()
                .map(|(k, v)| (k.clone(), from_serde(v)))
                .collect(),
        ),
    }
}

fn number_from_serde(number: &serde_json::Number) -> Value {
    if number.is_i64() || number.is_u64() {
        Value::Int(number.to_string())
    } else {
        Value::Float(number.as_f64().unwrap_or(f64::NAN))
    }
}

/// JSON text exactly as Python's default `json.dumps` writes it: `", "` and `": "`, non-ASCII escaped.
pub fn py_dumps(value: &serde_json::Value) -> String {
    dumps(&from_serde(value), true)
}

pub fn quote(text: &str, ensure_ascii: bool) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    write_string(&mut out, text, ensure_ascii);
    out
}

/// What `json.dump(value, fp, indent=...)` hands to `fp.write`, chunk by chunk.
pub struct Chunks {
    pub pieces: Vec<String>,
    /// Python's encoder raised `RecursionError` after `pieces`: a container sat deeper than allowed.
    pub too_deep: bool,
}

struct ChunkWriter<'a> {
    indent: &'a str,
    ensure_ascii: bool,
    max_depth: usize,
    pieces: Vec<String>,
}

/// Chunks as Python's `_make_iterencode` yields them with an indent and `(',', ': ')`.
/// `max_depth` counts containers from the top, the one that would be past it is not started.
pub fn indented_chunks(
    value: &Value,
    indent: &str,
    ensure_ascii: bool,
    max_depth: usize,
) -> Chunks {
    let mut writer = ChunkWriter {
        indent,
        ensure_ascii,
        max_depth,
        pieces: Vec::new(),
    };
    let finished = writer.top(value);
    Chunks {
        pieces: writer.pieces,
        too_deep: !finished,
    }
}

impl ChunkWriter<'_> {
    fn scalar(&self, value: &Value) -> Option<String> {
        match value {
            Value::List(_) | Value::Dict(_) => None,
            _ => Some(dumps(value, self.ensure_ascii)),
        }
    }

    fn top(&mut self, value: &Value) -> bool {
        match self.scalar(value) {
            Some(text) => {
                self.pieces.push(text);
                true
            }
            None => self.container(value, 0),
        }
    }

    fn container(&mut self, value: &Value, level: usize) -> bool {
        if level >= self.max_depth {
            return false;
        }
        match value {
            Value::List(items) => self.list(items, level),
            Value::Dict(pairs) => self.dict(pairs, level),
            _ => true,
        }
    }

    fn newline_indent(&self, level: usize) -> String {
        format!("\n{}", self.indent.repeat(level))
    }

    fn list(&mut self, items: &[Value], level: usize) -> bool {
        if items.is_empty() {
            self.pieces.push("[]".to_string());
            return true;
        }
        let newline_indent = self.newline_indent(level + 1);
        let mut buf = format!("[{newline_indent}");
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                buf = format!(",{newline_indent}");
            }
            if !self.item(buf.clone(), item, level + 1) {
                return false;
            }
        }
        self.close(level, "]");
        true
    }

    fn item(&mut self, buf: String, item: &Value, level: usize) -> bool {
        match self.scalar(item) {
            Some(text) => {
                self.pieces.push(buf + &text);
                true
            }
            None => {
                self.pieces.push(buf);
                self.container(item, level)
            }
        }
    }

    fn dict(&mut self, pairs: &[(String, Value)], level: usize) -> bool {
        if pairs.is_empty() {
            self.pieces.push("{}".to_string());
            return true;
        }
        self.pieces.push("{".to_string());
        let newline_indent = self.newline_indent(level + 1);
        for (index, (key, item)) in pairs.iter().enumerate() {
            let separator = if index == 0 { "" } else { "," };
            self.pieces.push(format!("{separator}{newline_indent}"));
            self.pieces.push(quote(key, self.ensure_ascii));
            self.pieces.push(": ".to_string());
            if !self.member(item, level + 1) {
                return false;
            }
        }
        self.close(level, "}");
        true
    }

    fn member(&mut self, item: &Value, level: usize) -> bool {
        match self.scalar(item) {
            Some(text) => {
                self.pieces.push(text);
                true
            }
            None => self.container(item, level),
        }
    }

    fn close(&mut self, level: usize, bracket: &str) {
        self.pieces.push(self.newline_indent(level));
        self.pieces.push(bracket.to_string());
    }
}

struct Parser<'a> {
    chars: &'a [char],
    depth: usize,
    options: ParseOptions,
    lone_surrogates: Cell<usize>,
}

fn syntax(chars: &[char], message: &str, pos: usize) -> ParseError {
    let before = &chars[..pos.min(chars.len())];
    let line = before.iter().filter(|c| **c == '\n').count() + 1;
    let column = match before.iter().rposition(|c| *c == '\n') {
        Some(newline) => pos - newline,
        None => pos + 1,
    };
    ParseError::Syntax(format!(
        "{}: line {} column {} (char {})",
        message, line, column, pos
    ))
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

impl<'a> Parser<'a> {
    fn fail(&self, message: &str, pos: usize) -> Fail {
        Fail::Error(syntax(self.chars, message, pos))
    }

    fn at(&self, pos: usize) -> Option<char> {
        self.chars.get(pos).copied()
    }

    fn skip_space(&self, mut pos: usize) -> usize {
        while self.at(pos).is_some_and(is_space) {
            pos += 1;
        }
        pos
    }

    fn document(&mut self) -> Result<Value, ParseError> {
        let start = self.skip_space(0);
        let (value, end) = match self.value(start) {
            Ok(done) => done,
            Err(Fail::Stop(pos)) => return Err(syntax(self.chars, "Expecting value", pos)),
            Err(Fail::Error(error)) => return Err(error),
        };
        let end = self.skip_space(end);
        if end != self.chars.len() {
            return Err(syntax(self.chars, "Extra data", end));
        }
        Ok(value)
    }

    fn value(&mut self, pos: usize) -> Scan {
        let Some(c) = self.at(pos) else {
            return Err(Fail::Stop(pos));
        };
        match c {
            '"' => self
                .string(pos + 1)
                .map(|(text, end)| (Value::Str(text), end)),
            '{' => self.nested("object", pos + 1, Parser::object),
            '[' => self.nested("array", pos + 1, Parser::array),
            'n' if self.literal(pos, "null") => Ok((Value::Null, pos + 4)),
            't' if self.literal(pos, "true") => Ok((Value::Bool(true), pos + 4)),
            'f' if self.literal(pos, "false") => Ok((Value::Bool(false), pos + 5)),
            'N' if self.literal(pos, "NaN") => self.constant("NaN", f64::NAN, pos),
            'I' if self.literal(pos, "Infinity") => self.constant("Infinity", f64::INFINITY, pos),
            '-' if self.literal(pos, "-Infinity") => {
                self.constant("-Infinity", f64::NEG_INFINITY, pos)
            }
            _ => self.number(pos),
        }
    }

    fn constant(&self, word: &str, number: f64, pos: usize) -> Scan {
        if self.options.reject_constants {
            return Err(Fail::Error(ParseError::Syntax(format!(
                "{word} is not allowed"
            ))));
        }
        Ok((Value::Float(number), pos + word.chars().count()))
    }

    fn literal(&self, pos: usize, word: &str) -> bool {
        word.chars()
            .enumerate()
            .all(|(offset, c)| self.at(pos + offset) == Some(c))
    }

    fn nested(
        &mut self,
        kind: &str,
        pos: usize,
        parse: fn(&mut Parser<'a>, usize) -> Scan,
    ) -> Scan {
        if self.depth >= self.options.max_depth.unwrap_or(MAX_DEPTH) {
            let message = format!(
                "maximum recursion depth exceeded while decoding a JSON {} from a unicode string",
                kind
            );
            return Err(Fail::Error(ParseError::Depth(message)));
        }
        self.depth += 1;
        let result = parse(self, pos);
        self.depth -= 1;
        result
    }

    fn digits_from(&self, mut pos: usize) -> usize {
        while self.at(pos).is_some_and(|c| c.is_ascii_digit()) {
            pos += 1;
        }
        pos
    }

    fn number(&self, start: usize) -> Scan {
        let mut pos = start;
        if self.at(pos) == Some('-') {
            pos += 1;
        }
        match self.at(pos) {
            Some('1'..='9') => pos = self.digits_from(pos),
            Some('0') => pos += 1,
            _ => return Err(Fail::Stop(start)),
        }
        let mut is_float = false;
        if self.at(pos) == Some('.') && self.at(pos + 1).is_some_and(|c| c.is_ascii_digit()) {
            pos = self.digits_from(pos + 1);
            is_float = true;
        }
        if let Some(end) = self.exponent_end(pos) {
            pos = end;
            is_float = true;
        }
        let text: String = self.chars[start..pos].iter().collect();
        if !is_float {
            self.check_int_digits(&text)?;
        }
        Ok((number_value(&text, is_float), pos))
    }

    fn check_int_digits(&self, text: &str) -> Result<(), Fail> {
        let digits = text.trim_start_matches('-').len();
        match self.options.int_max_str_digits {
            Some(limit) if digits > limit => Err(Fail::Error(ParseError::Syntax(format!(
                "Exceeds the limit ({limit} digits) for integer string conversion: \
                 value has {digits} digits; use sys.set_int_max_str_digits() to increase the limit"
            )))),
            _ => Ok(()),
        }
    }

    fn decoded(&self, code: u32) -> char {
        if !(0xD800..=0xDFFF).contains(&code) {
            return char::from_u32(code).unwrap_or('\u{FFFD}');
        }
        self.lone_surrogates.set(self.lone_surrogates.get() + 1);
        self.options
            .surrogate_base
            .and_then(|base| char::from_u32(base + code - 0xD800))
            .unwrap_or('\u{FFFD}')
    }

    fn exponent_end(&self, pos: usize) -> Option<usize> {
        if !matches!(self.at(pos), Some('e') | Some('E')) {
            return None;
        }
        let mut digits_at = pos + 1;
        if matches!(self.at(digits_at), Some('+') | Some('-')) {
            digits_at += 1;
        }
        let end = self.digits_from(digits_at);
        if end > digits_at {
            Some(end)
        } else {
            None
        }
    }

    /// Python 3.13 reports a comma right before the closing bracket at the comma itself.
    fn after_comma(&self, comma: usize, close: char, kind: &str) -> Result<usize, Fail> {
        let next = self.skip_space(comma + 1);
        if self.at(next) == Some(close) {
            return Err(self.fail(
                &format!("Illegal trailing comma before end of {kind}"),
                comma,
            ));
        }
        Ok(next)
    }

    fn array(&mut self, start: usize) -> Scan {
        let mut items = Vec::new();
        let mut pos = self.skip_space(start);
        if self.at(pos) == Some(']') {
            return Ok((Value::List(items), pos + 1));
        }
        loop {
            let (item, end) = self.value(pos)?;
            items.push(item);
            pos = self.skip_space(end);
            match self.at(pos) {
                Some(']') => return Ok((Value::List(items), pos + 1)),
                Some(',') => pos = self.after_comma(pos, ']', "array")?,
                _ => return Err(self.fail("Expecting ',' delimiter", pos)),
            }
        }
    }

    fn object(&mut self, start: usize) -> Scan {
        let mut pairs: Vec<(String, Value)> = Vec::new();
        let mut positions: HashMap<String, usize> = HashMap::new();
        let mut pos = self.skip_space(start);
        if self.at(pos) == Some('}') {
            return Ok((Value::Dict(pairs), pos + 1));
        }
        loop {
            if self.at(pos) != Some('"') {
                return Err(self.fail("Expecting property name enclosed in double quotes", pos));
            }
            let (key, after_key) = self.string(pos + 1)?;
            pos = self.skip_space(after_key);
            if self.at(pos) != Some(':') {
                return Err(self.fail("Expecting ':' delimiter", pos));
            }
            pos = self.skip_space(pos + 1);
            let (item, end) = self.value(pos)?;
            store_pair(&mut pairs, &mut positions, key, item);
            pos = self.skip_space(end);
            match self.at(pos) {
                Some('}') => return Ok((Value::Dict(pairs), pos + 1)),
                Some(',') => pos = self.after_comma(pos, '}', "object")?,
                _ => return Err(self.fail("Expecting ',' delimiter", pos)),
            }
        }
    }

    fn string(&self, start: usize) -> Result<(String, usize), Fail> {
        let begin = start - 1;
        let len = self.chars.len();
        let mut out = String::new();
        let mut end = start;
        loop {
            let mut next = end;
            while next < len && self.chars[next] != '"' && self.chars[next] != '\\' {
                if (self.chars[next] as u32) <= 0x1f {
                    return Err(self.fail("Invalid control character at", next));
                }
                next += 1;
            }
            if next >= len {
                return Err(self.fail("Unterminated string starting at", begin));
            }
            out.extend(&self.chars[end..next]);
            let terminator = self.chars[next];
            next += 1;
            if terminator == '"' {
                return Ok((out, next));
            }
            if next == len {
                return Err(self.fail("Unterminated string starting at", begin));
            }
            end = self.escape(next, &mut out)?;
        }
    }

    fn escape(&self, next: usize, out: &mut String) -> Result<usize, Fail> {
        let c = self.chars[next];
        if c == 'u' {
            return self.unicode_escape(next + 1, out);
        }
        match simple_escape(c) {
            Some(decoded) => {
                out.push(decoded);
                Ok(next + 1)
            }
            None => Err(self.fail("Invalid \\escape", next - 1)),
        }
    }

    fn hex4(&self, from: usize, error_at: usize) -> Result<u32, Fail> {
        let mut value = 0u32;
        for pos in from..from + 4 {
            let digit = self.chars[pos]
                .to_digit(16)
                .filter(|_| self.chars[pos].is_ascii());
            match digit {
                Some(d) => value = (value << 4) | d,
                None => return Err(self.fail("Invalid \\uXXXX escape", error_at)),
            }
        }
        Ok(value)
    }

    fn unicode_escape(&self, next: usize, out: &mut String) -> Result<usize, Fail> {
        let mut end = next + 4;
        if end > self.chars.len() {
            return Err(self.fail("Invalid \\uXXXX escape", next - 1));
        }
        let mut code = self.hex4(next, end - 5)?;
        let is_high = (0xD800..=0xDBFF).contains(&code);
        if is_high
            && end + 6 < self.chars.len()
            && self.chars[end] == '\\'
            && self.chars[end + 1] == 'u'
        {
            end += 6;
            let low = self.hex4(end - 4, end - 5)?;
            if (0xDC00..=0xDFFF).contains(&low) {
                code = 0x10000 + (((code - 0xD800) << 10) | (low - 0xDC00));
            } else {
                end -= 6;
            }
        }
        out.push(self.decoded(code));
        Ok(end)
    }
}

fn simple_escape(c: char) -> Option<char> {
    match c {
        '"' => Some('"'),
        '\\' => Some('\\'),
        '/' => Some('/'),
        'b' => Some('\u{8}'),
        'f' => Some('\u{c}'),
        'n' => Some('\n'),
        'r' => Some('\r'),
        't' => Some('\t'),
        _ => None,
    }
}

fn store_pair(
    pairs: &mut Vec<(String, Value)>,
    positions: &mut HashMap<String, usize>,
    key: String,
    value: Value,
) {
    match positions.get(&key) {
        Some(&slot) => pairs[slot].1 = value,
        None => {
            positions.insert(key.clone(), pairs.len());
            pairs.push((key, value));
        }
    }
}

fn number_value(text: &str, is_float: bool) -> Value {
    if is_float {
        return Value::Float(text.parse::<f64>().unwrap_or(f64::NAN));
    }
    match text {
        "-0" => Value::Int("0".to_string()),
        _ => Value::Int(text.to_string()),
    }
}

fn write_value(out: &mut String, value: &Value, ensure_ascii: bool) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Int(digits) => out.push_str(digits),
        Value::Float(number) => out.push_str(&float_repr(*number)),
        Value::Str(text) => write_string(out, text, ensure_ascii),
        Value::List(items) => write_list(out, items, ensure_ascii),
        Value::Dict(pairs) => write_dict(out, pairs, ensure_ascii),
    }
}

fn write_list(out: &mut String, items: &[Value], ensure_ascii: bool) {
    out.push('[');
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        write_value(out, item, ensure_ascii);
    }
    out.push(']');
}

fn write_dict(out: &mut String, pairs: &[(String, Value)], ensure_ascii: bool) {
    out.push('{');
    for (index, (key, item)) in pairs.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        write_string(out, key, ensure_ascii);
        out.push_str(": ");
        write_value(out, item, ensure_ascii);
    }
    out.push('}');
}

fn write_string(out: &mut String, text: &str, ensure_ascii: bool) {
    out.push('"');
    for c in text.chars() {
        write_char(out, c, ensure_ascii);
    }
    out.push('"');
}

fn write_char(out: &mut String, c: char, ensure_ascii: bool) {
    match c {
        '"' => out.push_str("\\\""),
        '\\' => out.push_str("\\\\"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        '\u{8}' => out.push_str("\\b"),
        '\u{c}' => out.push_str("\\f"),
        c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
        c if ensure_ascii && !c.is_ascii() => push_unicode_escape(out, c),
        c => out.push(c),
    }
}

fn push_unicode_escape(out: &mut String, c: char) {
    let mut units = [0u16; 2];
    for unit in c.encode_utf16(&mut units) {
        out.push_str(&format!("\\u{:04x}", unit));
    }
}

/// Python `repr` of a float: `nan`, `inf` and `-inf` where JSON would write `NaN` and `Infinity`.
pub fn py_float_repr(number: f64) -> String {
    if number.is_nan() {
        return "nan".to_string();
    }
    if number.is_infinite() {
        return if number > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    float_repr(number)
}

/// Python's `repr(float)`, with `NaN` and `Infinity` as `json` writes them.
pub fn float_repr(number: f64) -> String {
    if number.is_nan() {
        return "NaN".to_string();
    }
    if number.is_infinite() {
        return if number > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_string();
    }
    let scientific = format!("{:e}", number.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let mut digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let sign = if number.is_sign_negative() { "-" } else { "" };
    format!(
        "{}{}",
        sign,
        repr_digits(round_half_to_even(&mut digits, number.abs()), exponent)
    )
}

/// Python's `repr` rounds an exact half to the even last digit; Rust's `{:e}` rounds it up.
/// When the float's exact decimal expansion ends in a `5` at the first dropped digit, the two
/// shortest candidates are equally close, so the last digit Rust chose may need flipping.
fn round_half_to_even(digits: &mut String, number: f64) -> &str {
    if digits.len() < 2 {
        return digits;
    }
    let Some(exact) = exact_decimal_digits(number) else {
        return digits;
    };
    if exact.len() != digits.len() + 1 || !exact.ends_with('5') {
        return digits;
    }
    let last = digits.as_bytes()[digits.len() - 1];
    if last.is_multiple_of(2) {
        return digits;
    }
    // The exact value is halfway between the two candidates at this precision.
    // Python takes the even last digit; Rust took one of the two, whichever it is.
    if exact[..digits.len() - 1] == digits[..digits.len() - 1] {
        let pos = digits.len() - 1;
        if last == exact.as_bytes()[pos] {
            digits.replace_range(pos..pos + 1, &((last + 1) as char).to_string());
        } else if last == exact.as_bytes()[pos] + 1 {
            digits.replace_range(pos..pos + 1, &((last - 1) as char).to_string());
        }
    }
    digits
}

/// The exact decimal digits of a finite float, trailing zeros stripped, or `None` when the
/// value is an integer (no dropped digit can be a tie) or zero.
fn exact_decimal_digits(number: f64) -> Option<String> {
    let bits = number.to_bits();
    let exponent_field = ((bits >> 52) & 0x7ff) as i32;
    let fraction = bits & ((1u64 << 52) - 1);
    let (mantissa, exponent2) = if exponent_field == 0 {
        (fraction, -1074)
    } else {
        (fraction | (1u64 << 52), exponent_field - 1023 - 52)
    };
    if mantissa == 0 || exponent2 >= 0 {
        return None;
    }
    let mut value = crate::bigint::BigInt::from_u128(mantissa as u128);
    for _ in 0..(-exponent2) as u32 {
        value = value.mul_small(5);
    }
    let mut digits = value.to_string();
    while digits.ends_with('0') {
        digits.pop();
    }
    Some(digits)
}

fn repr_digits(digits: &str, exponent: i32) -> String {
    if (-4..16).contains(&exponent) {
        return fixed_notation(digits, exponent);
    }
    let rest = &digits[1..];
    let fraction = if rest.is_empty() {
        String::new()
    } else {
        format!(".{}", rest)
    };
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{}{}e{}{:02}", &digits[..1], fraction, sign, exponent.abs())
}

fn fixed_notation(digits: &str, exponent: i32) -> String {
    if exponent < 0 {
        return format!("0.{}{}", "0".repeat((-exponent - 1) as usize), digits);
    }
    let int_len = exponent as usize + 1;
    if digits.len() <= int_len {
        return format!("{}{}.0", digits, "0".repeat(int_len - digits.len()));
    }
    format!("{}.{}", &digits[..int_len], &digits[int_len..])
}

#[cfg(test)]
mod tests {
    use super::{parse, py_dumps, ParseError};
    use serde_json::json;

    fn syntax_error(text: &str) -> String {
        match parse(text) {
            Err(ParseError::Syntax(message)) => message,
            _ => panic!("expected a syntax error for {text:?}"),
        }
    }

    fn dumped(text: &str) -> String {
        match parse(text) {
            Ok(value) => super::dumps(&value, true),
            Err(_) => panic!("expected {text:?} to parse"),
        }
    }

    #[test]
    fn a_repeated_key_keeps_its_first_position_and_its_last_value() {
        assert_eq!(
            dumped(r#"{"a": 1, "b": 2, "a": 3, "c": 4, "b": 5}"#),
            r#"{"a": 3, "b": 5, "c": 4}"#
        );
    }

    #[test]
    fn an_object_with_very_many_keys_parses_in_linear_time() {
        let body: Vec<String> = (0..60000).map(|n| format!("\"k{n}\": {n}")).collect();
        let text = format!("{{{}, \"k7\": 0}}", body.join(", "));
        let started = std::time::Instant::now();
        let parsed = dumped(&text);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(parsed.starts_with(r#"{"k0": 0, "k1": 1"#));
        assert!(parsed.contains(r#""k7": 0, "k8": 8"#));
    }

    fn escape(hex: &str) -> String {
        format!("\"{}{}", r"\u", hex)
    }

    #[test]
    fn a_full_escape_at_the_end_of_input_is_an_unterminated_string_like_python_3_13_17() {
        assert_eq!(
            syntax_error(&escape("00e9")),
            "Unterminated string starting at: line 1 column 1 (char 0)"
        );
    }

    #[test]
    fn a_short_escape_at_the_end_of_input_is_an_invalid_escape() {
        assert_eq!(
            syntax_error(&escape("00e")),
            "Invalid \\uXXXX escape: line 1 column 3 (char 2)"
        );
    }

    #[test]
    fn a_trailing_comma_is_reported_at_the_comma_like_python_3_13() {
        assert_eq!(
            syntax_error("[1,]"),
            "Illegal trailing comma before end of array: line 1 column 3 (char 2)"
        );
        assert_eq!(
            syntax_error("{\"a\":1, }"),
            "Illegal trailing comma before end of object: line 1 column 7 (char 6)"
        );
    }

    #[test]
    fn nesting_stops_one_level_past_python_3_13() {
        let deep = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
        let check = move || {
            assert!(parse(&deep(9998)).is_ok());
            assert!(matches!(parse(&deep(9999)), Err(ParseError::Depth(_))));
        };
        std::thread::Builder::new()
            .stack_size(super::DEEP_PARSE_STACK)
            .spawn(check)
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn writes_the_same_bytes_as_python_json_dumps() {
        let value = json!({"ts": 1765300000.123456, "hook": "x", "n": 3, "s": "é", "l": [1, {}]});
        let expected = format!(
            r#"{{"ts": 1765300000.123456, "hook": "x", "n": 3, "s": "{}e9", "l": [1, {{}}]}}"#,
            r"\u00"
        );
        assert_eq!(py_dumps(&value), expected);
    }

    #[test]
    fn float_repr_rounds_an_exact_half_to_even_like_python() {
        // These floats end in an exact decimal 5 at the first dropped digit, so the two
        // shortest candidates are equally close; Python picks the even last digit.
        for (text, expected) in [
            ("1793212897.22265625", "1793212897.2226562"),
            ("1798012886.26953125", "1798012886.2695312"),
            ("1797333215.33203125", "1797333215.3320312"),
        ] {
            assert_eq!(super::float_repr(text.parse().unwrap()), expected);
        }
        assert_eq!(super::float_repr(0.125), "0.125");
        assert_eq!(super::float_repr(2.5), "2.5");
        assert_eq!(super::float_repr(1.5), "1.5");
    }

    #[test]
    fn keeps_keys_in_insertion_order() {
        let mut map = serde_json::Map::new();
        map.insert("zeta".into(), json!(1));
        map.insert("alpha".into(), json!(2));
        assert_eq!(
            py_dumps(&serde_json::Value::Object(map)),
            r#"{"zeta": 1, "alpha": 2}"#
        );
    }
}
