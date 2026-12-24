use ctx_guard_common::pyint::is_py_space;
use regex::Regex;
use unicode_general_category::{get_general_category, GeneralCategory};
use unicode_normalization::UnicodeNormalization;

pub const MARKER: &str = "[redacted]";
const MIN_VALUE_CHARS: usize = 8;
const MAX_CODE_CHARS: usize = 1000;
const BLOCK_BODY_REACH: usize = 300;
const BLOCK_END_CHARS: usize = 100;
const BLOCK_BODY_CHARS: usize = 20_000;
const SPACE: &str = r"[\s\x1c-\x1f]";
const NOT_SPACE: &str = r"\s\x1c-\x1f";
const KEY_LOOKBACK: usize = 64;
const CODE_WORDS: [&str; 6] = ["none", "null", "nil", "true", "false", "undefined"];
const SECRET_PARTS: [&str; 11] = [
    "password",
    "passwd",
    "pwd",
    "passphrase",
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
    block_body: Regex,
    plain: Vec<Plain>,
    key_prefix: Regex,
    code_shape: Regex,
}

fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("fixed pattern compiles")
}

fn bearer_pattern() -> String {
    format!(
        r#"(?i)(authorization(?:\\*["'])?{SPACE}*[:=]{SPACE}*(?:\\*["'])?(?:bearer|basic|token){SPACE}+)[A-Za-z0-9._~+/=-]{{8,}}"#
    )
}

fn url_userinfo_pattern() -> String {
    format!(r#"(://[^{NOT_SPACE}/:@"'<>]*:)[^{NOT_SPACE}/"'<>]+(@)"#)
}

fn url_token_pattern() -> String {
    format!(r#"(://)[^{NOT_SPACE}/:@?#&"'<>]{{20,}}(@)"#)
}

fn cli_flag_pattern() -> String {
    format!(
        r#"(?i)(?-u:\b{{start-half}})(--(?:password|passwd|token|secret|api-key|apikey|api_key)(?:=|{SPACE}+))(?:"[^"\r\n]*"|'[^'\r\n]*'|[^{NOT_SPACE}"'-][^{NOT_SPACE}"']*)"#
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
        plain(r"(?-u:\b)(?:AKIA|ASIA)[A-Z0-9]{16}", &whole, true, true),
        plain(
            r"(?-u:\b)(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})",
            &whole,
            true,
            false,
        ),
        plain(
            r"(?-u:\b)(?:xox[abeprs]|xapp)-[A-Za-z0-9-]{10,}",
            &whole,
            true,
            false,
        ),
        plain(r"(?-u:\b)sk-[A-Za-z0-9_-]{20,}", &whole, true, false),
        plain(
            r"(?-u:\b)eyJ[A-Za-z0-9_-]{5,}\.eyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}",
            &whole,
            true,
            false,
        ),
        plain(
            r"(hooks\.slack\.com/(?:services|workflows|triggers)/)[A-Za-z0-9/_-]{20,}",
            &format!("${{1}}{MARKER}"),
            false,
            false,
        ),
        plain(
            r"(?-u:\b)(?:npm_[A-Za-z0-9]{30,}|[sr]k_(?:live|test)_[A-Za-z0-9]{16,}|AIza[A-Za-z0-9_-]{35}|glpat-[A-Za-z0-9_-]{20,}|SG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,})",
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
        plain(
            &url_token_pattern(),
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
        r#"(?i)((?:password|passwd|pwd|secret|token|apikey|api[_-]?key|access[_-]?key|private[_-]?key|credential|passphrase)[A-Za-z0-9_.-]{{0,48}})(?:\\*["'])?{SPACE}*[:=]{SPACE}*((?:\\*["'])?)"#
    )
}

fn code_shape_pattern() -> String {
    r"^(?:[A-Za-z_]+(?:\.[A-Za-z_]+)*(?:\(.*\)|\[.*\])|(?:os|process|self|this|config|settings|env|request|form|args|kwargs|params)(?:\.[A-Za-z_][A-Za-z0-9_]*)+(?:[(\[].*)?|\$[A-Za-z_][A-Za-z0-9_]*|\$\{[^}]*\}|%[A-Za-z0-9_]+%)$"
        .to_string()
}

impl Redactor {
    fn new() -> Redactor {
        Redactor {
            block_start: compile(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----"),
            block_end: compile(r"-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----"),
            block_body: compile(r"[A-Za-z0-9+/=]{40}|Proc-Type:|DEK-Info:"),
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

/// True when only blanks stand between the header and a line break, real or escaped as in JSON.
fn ends_its_line(after_header: &str) -> bool {
    let rest = after_header.trim_start_matches([' ', '\t']);
    let unescaped = rest.trim_start_matches('\\');
    let breaks: [char; 2] = if unescaped.len() < rest.len() {
        ['r', 'n']
    } else {
        ['\r', '\n']
    };
    unescaped.starts_with(breaks)
}

/// True when the header ends its line, as in a key file, or key text follows it on the same line.
fn has_key_body(redactor: &Redactor, text: &str, body_start: usize) -> bool {
    if ends_its_line(&text[body_start..]) {
        return true;
    }
    let reach = within_chars(text, body_start, BLOCK_BODY_REACH);
    redactor.block_body.is_match(&text[body_start..reach])
}

/// The END line, or the text end. A header quoted inside a line (a grep pattern, a sentence) has no
/// key after it and ends right there, so the text after it stays.
fn block_end_after(redactor: &Redactor, text: &str, body_start: usize) -> usize {
    let reach = within_chars(text, body_start, BLOCK_BODY_CHARS);
    let end_reach = within_chars(text, body_start, BLOCK_BODY_CHARS + BLOCK_END_CHARS);
    match redactor.block_end.find_at(&text[..end_reach], body_start) {
        Some(found) if found.start() <= reach => found.end(),
        _ if has_key_body(redactor, text, body_start) => text.len(),
        _ => body_start,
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

/// The opening quote of a value; an escaped one (JSON inside JSON) closes with an escaped one.
#[derive(Clone, Copy)]
struct Quote {
    mark: char,
    escaped: bool,
}

fn is_value_char_after(quote: Option<Quote>, c: char) -> bool {
    match quote {
        Some(Quote { mark, .. }) => c != mark && c != '\r' && c != '\n',
        None => is_value_char(c),
    }
}

fn value_text(rest: &str, quote: Option<Quote>) -> &str {
    let end = rest
        .find(|c| !is_value_char_after(quote, c))
        .unwrap_or(rest.len());
    match quote {
        Some(Quote { escaped: true, .. }) => rest[..end].trim_end_matches('\\'),
        _ => &rest[..end],
    }
}

struct Value {
    start: usize,
    chars: usize,
    bytes: usize,
    quote: Option<Quote>,
}

fn glued_after_empty_quote(rest: &str, mark: char) -> bool {
    let mut chars = rest.chars();
    chars.next() == Some(mark)
        && chars
            .next()
            .is_some_and(|c| !is_py_space(c) && !matches!(c, '"' | '\'' | ',' | ';' | '&'))
}

fn resolve_value(text: &str, start: usize, quote: Option<Quote>) -> Value {
    let rest = &text[start..];
    let value = value_text(rest, quote);
    let empty_then_glued =
        quote.is_some_and(|q| value.is_empty() && glued_after_empty_quote(rest, q.mark));
    if empty_then_glued {
        return resolve_value(text, start + 1, None);
    }
    Value {
        start,
        chars: value.chars().count(),
        bytes: value.len(),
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
    value.quote.is_some()
        || value.chars > MAX_CODE_CHARS
        || !looks_like_code(redactor, &rest[..value.bytes])
}

fn looks_like_folder(value: &str) -> bool {
    let below_root = value
        .strip_prefix('/')
        .is_some_and(|rest| rest.contains('/'));
    value == "~" || value.starts_with("~/") || below_root
}

/// True for the shell's PWD=/some/path. After a semicolon it is the password of a connection string.
fn is_shell_folder(text: &str, name: &str, name_end: usize, value: &str) -> bool {
    let before = &text[..name_end - name.len()];
    let after_semicolon = before.ends_with(';') || before.ends_with("; ");
    name == "PWD" && !after_semicolon && looks_like_folder(value)
}

/// True for max_tokens=200000000.
fn is_token_count(name: &str, value: &str) -> bool {
    key_parts(name).last().is_some_and(|part| part == "tokens")
        && value.bytes().all(|b| b.is_ascii_digit())
}

fn is_plain_value(text: &str, name: &str, name_end: usize, value: &str) -> bool {
    is_token_count(name, value) || is_shell_folder(text, name, name_end, value)
}

fn opening_quote(quote: Option<regex::Match>) -> Option<Quote> {
    let text = quote?.as_str();
    text.chars().next_back().map(|mark| Quote {
        mark,
        escaped: text.len() > 1,
    })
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
        let secret_word = caps.get(1).expect("key group always matches");
        let name = key_name(text, &secret_word);
        at = next_char_boundary(text, whole.start());
        if !is_secret_key(name) {
            continue;
        }
        let value = resolve_value(text, whole.end(), opening_quote(caps.get(2)));
        let written = &text[value.start..value.start + value.bytes];
        if value_is_secret(redactor, text, &value)
            && !is_plain_value(text, name, secret_word.end(), written)
        {
            out.push_str(&text[copied..value.start]);
            out.push_str(MARKER);
            copied = value.start + value.bytes;
            at = copied;
            count += 1;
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
