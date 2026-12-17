use ctx_guard_common::pyint::is_py_space;
use regex::Regex;
use unicode_general_category::{get_general_category, GeneralCategory};
use unicode_normalization::UnicodeNormalization;

pub const MARKER: &str = "[redacted]";
const MIN_VALUE_CHARS: usize = 8;
const BLOCK_BODY_CHARS: usize = 20_000;
const SPACE: &str = r"[\s\x1c-\x1f]";
const NOT_SPACE: &str = r"\s\x1c-\x1f";
const KEY_LOOKBACK: usize = 64;
const CODE_WORDS: [&str; 6] = ["none", "null", "nil", "true", "false", "undefined"];
const SECRET_PARTS: [&str; 10] = [
    "password",
    "passwd",
    "pwd",
    "secret",
    "secrets",
    "token",
    "tokens",
    "apikey",
    "credential",
    "credentials",
];
const SECRET_SUFFIXES: [&str; 4] = ["password", "passwd", "secret", "apikey"];
const SECRET_PAIRS: [(&str, &str); 3] = [("api", "key"), ("access", "key"), ("private", "key")];
const PLAIN_LAST_PARTS: [&str; 30] = [
    "field",
    "count",
    "list",
    "len",
    "length",
    "type",
    "name",
    "id",
    "ids",
    "path",
    "file",
    "dir",
    "url",
    "uri",
    "label",
    "input",
    "prompt",
    "placeholder",
    "required",
    "min",
    "max",
    "regex",
    "pattern",
    "limit",
    "ttl",
    "expiry",
    "expires",
    "header",
    "env",
    "var",
];

struct Plain {
    regex: Regex,
    replacement: String,
    word_start: bool,
    word_end: bool,
}

struct Redactor {
    block_start: Regex,
    block_end: Regex,
    plain: Vec<Plain>,
    key_prefix: Regex,
    code_shape: Regex,
}

fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("fixed pattern compiles")
}

fn bearer_pattern() -> String {
    format!(
        r#"(?i)(authorization{SPACE}*[:=]{SPACE}*["']?(?:bearer|basic){SPACE}+)[A-Za-z0-9._~+/=-]{{8,}}"#
    )
}

fn url_userinfo_pattern() -> String {
    format!(r#"(://[^{NOT_SPACE}/:@"'<>]+:)[^{NOT_SPACE}/@"'<>]+(@)"#)
}

fn cli_flag_pattern() -> String {
    format!(
        r#"(?i)(--(?:password|passwd|token|secret|api-key|apikey|api_key)(?:=|{SPACE}+))(?:"[^"\r\n]*"|'[^'\r\n]*'|[^{NOT_SPACE}"'-][^{NOT_SPACE}"']*)"#
    )
}

fn plain(pattern: &str, replacement: &str, word_start: bool, word_end: bool) -> Plain {
    Plain {
        regex: compile(pattern),
        replacement: replacement.to_string(),
        word_start,
        word_end,
    }
}

fn token_patterns() -> Vec<Plain> {
    let whole = MARKER.to_string();
    vec![
        plain(r"(?:AKIA|ASIA)[A-Z0-9]{16}", &whole, true, true),
        plain(
            r"(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})",
            &whole,
            true,
            false,
        ),
        plain(r"xox[abprs]-[A-Za-z0-9-]{10,}", &whole, true, false),
        plain(r"sk-[A-Za-z0-9_-]{20,}", &whole, true, false),
        plain(
            r"eyJ[A-Za-z0-9_-]{5,}\.eyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}",
            &whole,
            true,
            false,
        ),
    ]
}

fn plain_patterns() -> Vec<Plain> {
    let keep_first = format!("${{1}}{MARKER}");
    let mut all = vec![
        plain(&bearer_pattern(), &keep_first, false, false),
        plain(
            &url_userinfo_pattern(),
            &format!("${{1}}{MARKER}${{2}}"),
            false,
            false,
        ),
        plain(&cli_flag_pattern(), &keep_first, true, false),
    ];
    all.extend(token_patterns());
    all
}

fn key_prefix_pattern() -> String {
    format!(
        r#"(?i)((?:password|passwd|pwd|secret|token|apikey|api[_-]?key|access[_-]?key|private[_-]?key|credential)[A-Za-z0-9_.-]{{0,48}})["']?{SPACE}*[:=]{SPACE}*(["']?)"#
    )
}

fn code_shape_pattern() -> String {
    r"^(?:[A-Za-z_]+(?:\.[A-Za-z_]+)*(?:\(.*\)|\[.*\])|(?:os|process|self|this|config|settings|env|request|form|args|kwargs|params)(?:\.[A-Za-z_][A-Za-z0-9_]*)+(?:[(\[].*)?|\$[A-Za-z_][A-Za-z0-9_]*|\$\{[^}]*\}|%[A-Za-z0-9_]+%)$"
        .to_string()
}

impl Redactor {
    fn new() -> Redactor {
        Redactor {
            block_start: compile(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----"),
            block_end: compile(r"-----END [A-Z0-9 ]*PRIVATE KEY-----"),
            plain: plain_patterns(),
            key_prefix: compile(&key_prefix_pattern()),
            code_shape: compile(&code_shape_pattern()),
        }
    }
}

fn hides_text(c: char) -> bool {
    if ('\u{e0000}'..'\u{e0080}').contains(&c) {
        return true;
    }
    let hidden = matches!(
        get_general_category(c),
        GeneralCategory::Control | GeneralCategory::Format
    );
    hidden && !is_py_space(c)
}

/// The text as the excerpt sanitiser will leave it, but with marks kept apart from their letters.
///
/// A letter that a later NFKC would merge with a following mark (P and an acute) would otherwise stop a token from matching.
fn decomposed(text: &str) -> String {
    text.nfkd().filter(|c| !hides_text(*c)).collect()
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn edges_clean(text: &str, found: &regex::Match, pattern: &Plain) -> bool {
    let before_ok = !pattern.word_start
        || !text[..found.start()]
            .chars()
            .next_back()
            .is_some_and(is_word);
    let after_ok = !pattern.word_end || !text[found.end()..].chars().next().is_some_and(is_word);
    before_ok && after_ok
}

fn redact_plain(pattern: &Plain, text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    let mut copied = 0;
    let mut at = 0;
    while at <= text.len() {
        let Some(caps) = pattern.regex.captures_at(text, at) else {
            break;
        };
        let found = caps.get(0).expect("group 0 always matches");
        if edges_clean(text, &found, pattern) {
            out.push_str(&text[copied..found.start()]);
            caps.expand(&pattern.replacement, &mut out);
            copied = found.end();
            at = copied;
            count += 1;
        } else {
            at = next_char_boundary(text, found.start());
        }
    }
    out.push_str(&text[copied..]);
    (out, count)
}

fn next_char_boundary(text: &str, index: usize) -> usize {
    text[index..]
        .chars()
        .next()
        .map_or(text.len(), |c| index + c.len_utf8())
}

fn within_chars(text: &str, from: usize, limit: usize) -> usize {
    text[from..]
        .char_indices()
        .nth(limit)
        .map_or(text.len(), |(offset, _)| from + offset)
}

fn block_end_after(redactor: &Redactor, text: &str, body_start: usize) -> usize {
    let reach = within_chars(text, body_start, BLOCK_BODY_CHARS);
    match redactor.block_end.find_at(text, body_start) {
        Some(found) if found.start() <= reach => found.end(),
        _ => text.len(),
    }
}

fn redact_blocks(redactor: &Redactor, text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    let mut copied = 0;
    while let Some(header) = redactor.block_start.find_at(text, copied) {
        out.push_str(&text[copied..header.start()]);
        out.push_str(MARKER);
        copied = block_end_after(redactor, text, header.end());
        count += 1;
    }
    out.push_str(&text[copied..]);
    (out, count)
}

fn is_value_char(c: char) -> bool {
    !(is_py_space(c) || matches!(c, '"' | '\'' | ',' | ';' | '&'))
}

fn is_value_char_after(quote: Option<char>, c: char) -> bool {
    match quote {
        Some(mark) => c != mark && c != '\r' && c != '\n',
        None => is_value_char(c),
    }
}

fn value_chars(rest: &str, quote: Option<char>) -> (usize, usize) {
    rest.chars()
        .take_while(|c| is_value_char_after(quote, *c))
        .fold((0, 0), |(chars, bytes), c| {
            (chars + 1, bytes + c.len_utf8())
        })
}

struct Value {
    start: usize,
    chars: usize,
    bytes: usize,
    quote: Option<char>,
}

fn glued_after_empty_quote(rest: &str, mark: char) -> bool {
    let mut chars = rest.chars();
    chars.next() == Some(mark)
        && chars
            .next()
            .is_some_and(|c| !is_py_space(c) && !matches!(c, '"' | '\'' | ',' | ';' | '&'))
}

fn resolve_value(text: &str, start: usize, quote: Option<char>) -> Value {
    let rest = &text[start..];
    let (chars, bytes) = value_chars(rest, quote);
    let empty_then_glued =
        quote.is_some_and(|mark| chars == 0 && glued_after_empty_quote(rest, mark));
    if empty_then_glued {
        return resolve_value(text, start + 1, None);
    }
    Value {
        start,
        chars,
        bytes,
        quote,
    }
}

fn is_ascii_word_char(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

fn starts_new_word(name: &[u8], index: usize) -> bool {
    let (char, before) = (name[index], name[index - 1]);
    if !char.is_ascii_uppercase() {
        return false;
    }
    if before.is_ascii_lowercase() || before.is_ascii_digit() {
        return true;
    }
    let after_is_lower = name.get(index + 1).is_some_and(u8::is_ascii_lowercase);
    before.is_ascii_uppercase() && after_is_lower
}

fn flush_part(parts: &mut Vec<String>, current: &mut String) {
    if !current.is_empty() {
        parts.push(current.to_ascii_lowercase());
        current.clear();
    }
}

fn key_parts(name: &str) -> Vec<String> {
    let bytes = name.as_bytes();
    let mut parts = Vec::new();
    let mut current = String::new();
    for (index, &b) in bytes.iter().enumerate() {
        if !is_ascii_word_char(b) {
            flush_part(&mut parts, &mut current);
        } else {
            if !current.is_empty() && starts_new_word(bytes, index) {
                flush_part(&mut parts, &mut current);
            }
            current.push(b as char);
        }
    }
    flush_part(&mut parts, &mut current);
    parts
}

fn names_a_secret(parts: &[String]) -> bool {
    let single = parts.iter().any(|part| {
        SECRET_PARTS.contains(&part.as_str())
            || SECRET_SUFFIXES.iter().any(|suffix| part.ends_with(suffix))
    });
    single
        || parts.windows(2).any(|pair| {
            SECRET_PAIRS
                .iter()
                .any(|(a, b)| pair[0] == *a && pair[1] == *b)
        })
}

fn is_secret_key(name: &str) -> bool {
    let parts = key_parts(name);
    let Some(last) = parts.last() else {
        return false;
    };
    !PLAIN_LAST_PARTS.contains(&last.as_str()) && names_a_secret(&parts)
}

fn is_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
}

fn key_name<'a>(text: &'a str, name: &regex::Match) -> &'a str {
    let floor = text[..name.start()]
        .chars()
        .rev()
        .take(KEY_LOOKBACK)
        .take_while(|c| is_key_char(*c))
        .map(char::len_utf8)
        .sum::<usize>();
    &text[name.start() - floor..name.end()]
}

fn looks_like_code(redactor: &Redactor, value: &str) -> bool {
    let lowered = value.to_ascii_lowercase();
    CODE_WORDS.contains(&lowered.as_str()) || redactor.code_shape.is_match(value)
}

fn value_is_secret(redactor: &Redactor, text: &str, value: &Value) -> bool {
    let rest = &text[value.start..];
    if value.chars < MIN_VALUE_CHARS || rest.starts_with(MARKER) {
        return false;
    }
    value.quote.is_some() || !looks_like_code(redactor, &rest[..value.bytes])
}

fn opening_quote(quote: Option<regex::Match>) -> Option<char> {
    quote.and_then(|found| found.as_str().chars().next())
}

fn redact_key_values(redactor: &Redactor, text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    let mut copied = 0;
    let mut at = 0;
    while at <= text.len() {
        let Some(caps) = redactor.key_prefix.captures_at(text, at) else {
            break;
        };
        let whole = caps.get(0).expect("group 0 always matches");
        let name = caps.get(1).expect("key group always matches");
        let value = resolve_value(text, whole.end(), opening_quote(caps.get(2)));
        if is_secret_key(key_name(text, &name)) && value_is_secret(redactor, text, &value) {
            out.push_str(&text[copied..value.start]);
            out.push_str(MARKER);
            copied = value.start + value.bytes;
            at = copied;
            count += 1;
        } else {
            at = next_char_boundary(text, whole.start());
        }
    }
    out.push_str(&text[copied..]);
    (out, count)
}

/// (text with likely secrets replaced by MARKER, how many were replaced).
pub fn redact(text: &str) -> (String, usize) {
    let redactor = Redactor::new();
    let (mut current, mut total) = redact_blocks(&redactor, &decomposed(text));
    for pattern in &redactor.plain {
        let (next, found) = redact_plain(pattern, &current);
        current = next;
        total += found;
    }
    let (next, found) = redact_key_values(&redactor, &current);
    (next.nfkc().collect(), total + found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_an_aws_key_and_counts_it() {
        let (text, count) = redact("key AKIAABCDEFGHIJKLMNOP end");
        assert_eq!(text, format!("key {MARKER} end"));
        assert_eq!(count, 1);
    }

    #[test]
    fn leaves_plain_text_alone() {
        let (text, count) = redact("nothing secret in this line");
        assert_eq!(text, "nothing secret in this line");
        assert_eq!(count, 0);
    }

    #[test]
    fn does_not_redact_a_value_that_is_already_redacted() {
        let (text, count) = redact("token=[redacted]abcdefgh");
        assert_eq!(text, "token=[redacted]abcdefgh");
        assert_eq!(count, 0);
    }

    #[test]
    fn replaces_a_private_key_block() {
        let (text, count) =
            redact("a -----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----\nz");
        assert_eq!(count, 1);
        assert!(text.ends_with("\nz"));
        assert!(!text.contains("abc"));
    }

    #[test]
    fn redacts_a_token_next_to_a_mark_or_zero_width_character() {
        for neighbour in [
            "\u{301}", "\u{200d}", "\u{203f}", "\u{e31}", "\u{663}", "\u{200b}",
        ] {
            let (before, _) = redact(&format!(
                "{neighbour}ghp_abcdefghijklmnopqrstuvwxyz0123 end"
            ));
            let (after, _) = redact(&format!("start AKIAABCDEFGHIJKLMNOP{neighbour}"));
            assert!(!before.contains("ghp_abcdef"), "{neighbour:?}");
            assert!(!after.contains("AKIAABCDEFG"), "{neighbour:?}");
        }
    }

    #[test]
    fn keeps_a_prefix_inside_an_ascii_word() {
        let text = "xghp_abcdefghijklmnopqrstuvwxyz0123 task-abcdefghijklmnopqrstuvwxyz";
        assert_eq!(redact(text), (text.to_string(), 0));
    }

    #[test]
    fn finds_a_token_after_a_rejected_one() {
        let (text, count) = redact("xsk-sk-abcdefghijklmnopqrstuvwxyz");
        assert_eq!(count, 1);
        assert!(!text.contains("abcdefghij"));
    }

    #[test]
    fn redacts_a_secret_split_by_a_hidden_character() {
        for input in [
            "AKIA\u{200b}ABCDEFGHIJKLMNOP",
            "pass\u{200b}word=hunter2hunter2",
            "\u{ff21}\u{ff2b}\u{ff29}\u{ff21}ABCDEFGHIJKLMNOP",
        ] {
            let (text, count) = redact(input);
            assert_eq!(count, 1, "{input:?}");
            assert!(
                !text.contains("ABCDEFGH") && !text.contains("hunter2"),
                "{input:?}"
            );
        }
    }

    #[test]
    fn replaces_an_unclosed_private_key_to_the_end_of_the_text() {
        let body = "AAAA".repeat(6000);
        let (text, count) = redact(&format!("before -----BEGIN PRIVATE KEY-----\n{body}"));
        assert_eq!((text.as_str(), count), ("before [redacted]", 1));
    }

    #[test]
    fn replaces_a_quoted_value_whole() {
        let (text, count) = redact("password: \"two words here\" after");
        assert_eq!(
            (text.as_str(), count),
            ("password: \"[redacted]\" after", 1)
        );
        let (text, count) = redact("token: \"short\" after");
        assert_eq!((text.as_str(), count), ("token: \"short\" after", 0));
    }

    #[test]
    fn leaves_code_that_only_mentions_a_secret_word() {
        for line in [
            "password_field = form.get('x')",
            "token_count = len(tokens_list)",
            "token = os.environ['TOKENVALUE1']",
            "password = getenv('PASSWORD_NAME')",
            "api_key = ${API_KEY_FROM_VAULT}",
            "password: $PASSWORD_VARIABLE",
            "access_key = process.env.ACCESS_KEY_ID",
            "password = null",
        ] {
            assert_eq!(redact(line), (line.to_string(), 0), "{line}");
        }
    }

    #[test]
    fn replaces_real_secrets_next_to_a_key_name() {
        for (line, expected) in [
            ("password=hunter2xyz", "password=[redacted]"),
            ("API_KEY: \"abc def ghi\"", "API_KEY: \"[redacted]\""),
            (
                "\"access_token\": \"eyJabcdefghij\"",
                "\"access_token\": \"[redacted]\"",
            ),
            (
                "db_password = 'p4ss w0rd long'",
                "db_password = '[redacted]'",
            ),
        ] {
            assert_eq!(redact(line), (expected.to_string(), 1), "{line}");
        }
    }

    #[test]
    fn replaces_secret_key_names_and_other_shapes() {
        for (line, expected) in [
            (
                "SECRET_KEY=django-insecure-abcdefghijkl",
                "SECRET_KEY=[redacted]",
            ),
            ("secretKey=abcdefghijk", "secretKey=[redacted]"),
            ("token_value=abcdefghij", "token_value=[redacted]"),
            ("password_value: abcdefghij", "password_value: [redacted]"),
            ("password_hash=abcdefghij", "password_hash=[redacted]"),
            ("tokens=abcdefghij", "tokens=[redacted]"),
            ("DB_PASSWORD=hunter2xyz", "DB_PASSWORD=[redacted]"),
            ("secret=abc[1]def", "secret=[redacted]"),
            ("password=hunter2([x])abcd", "password=[redacted]"),
            ("password=abc1234567[0]", "password=[redacted]"),
            ("api_key=abcdefghij1(2)", "api_key=[redacted]"),
            ("--password hunter2xyz", "--password [redacted]"),
            ("--api-key=abcdefghijk", "--api-key=[redacted]"),
            ("--token \"abc def ghi\" go", "--token [redacted] go"),
            (
                "Authorization: Basic dXNlcjpwYXNz",
                "Authorization: Basic [redacted]",
            ),
            (
                "https://user:pa55w0rd@host/x",
                "https://user:[redacted]@host/x",
            ),
            ("password=\"\"abcdefghij", "password=\"\"[redacted]"),
        ] {
            assert_eq!(redact(line), (expected.to_string(), 1), "{line}");
        }
    }

    #[test]
    fn leaves_key_names_that_end_in_a_plain_word() {
        for line in [
            "password_field = abcdefghij",
            "token_count = abcdefghij",
            "tokens_list=abcdefghij",
            "DB_PASSWORD_FILE=/etc/abcdefg",
            "token_type=abcdefghij",
            "password=os.environ['X']",
            "token=self.token_abc",
            "api_key=get_api_key()",
            "password=None",
            "-p hunter2xyz",
        ] {
            assert_eq!(redact(line), (line.to_string(), 0), "{line}");
        }
    }

    #[test]
    fn two_megabytes_are_redacted_fast() {
        let prose = "the quick brown fox jumps over the lazy dog and talks about databases. "
            .repeat(28_000);
        let repeated = "password=abcdefghij ".repeat(100_000);
        for text in [prose, repeated] {
            let started = std::time::Instant::now();
            redact(&text);
            assert!(started.elapsed().as_secs_f64() < 15.0);
        }
    }
}
