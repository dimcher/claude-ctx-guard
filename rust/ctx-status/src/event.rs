//! The hook's input: whether the prompt is `/ctx-status`, and which session signal to read.
use crate::pystr::is_space;
use crate::textfile::parse_json;
use ctx_guard_common::md5::md5_hex;
use ctx_guard_common::pyjson::Value;

const COMMAND: &str = "/ctx-status";
const VERBOSE_FLAG: &str = "--verbose";
const MAX_KEY_CHARS: usize = 64;

pub struct Request {
    pub verbose: bool,
    pub key: Option<String>,
}

/// The request in a hook event, or `None` when the hook should print nothing.
pub fn parse_request(input: &[u8]) -> Option<Request> {
    let text = std::str::from_utf8(input).ok()?;
    let event = parse_json(text).ok()??;
    let words = command_words(prompt_text(&event)?)?;
    Some(Request {
        verbose: words.contains(&VERBOSE_FLAG),
        key: session_key(&event),
    })
}

/// The words after `/ctx-status` when the prompt is that command; `/ctx-statusfoo` is not.
fn command_words(prompt: &str) -> Option<Vec<&str>> {
    let mut words = prompt.split(is_space).filter(|word| !word.is_empty());
    (words.next()? == COMMAND).then(|| words.collect())
}

/// Python runs `str()` on the prompt, and only a string can start with `/`.
fn prompt_text(event: &Value) -> Option<&str> {
    match event.get("prompt")? {
        Value::Str(text) => Some(text),
        _ => None,
    }
}

fn non_empty_str<'a>(event: &'a Value, key: &str) -> Option<&'a str> {
    match event.get(key)? {
        Value::Str(text) if !text.is_empty() => Some(text),
        _ => None,
    }
}

fn session_key(event: &Value) -> Option<String> {
    if let Some(id) = non_empty_str(event, "session_id") {
        return Some(sanitized(id));
    }
    non_empty_str(event, "transcript_path").map(|path| md5_hex(path.as_bytes()))
}

fn sanitized(id: &str) -> String {
    id.chars()
        .map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '_' | '-' => c,
            _ => '_',
        })
        .take(MAX_KEY_CHARS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(json: &str) -> Option<Request> {
        parse_request(json.as_bytes())
    }

    #[test]
    fn only_the_command_prompt_is_answered() {
        assert!(request(r#"{"prompt": "hello"}"#).is_none());
        assert!(request(r#"{"prompt": ["/ctx-status"]}"#).is_none());
        assert!(request(r#"["/ctx-status"]"#).is_none());
        assert!(request("not json").is_none());
        assert!(request(r#"{"prompt": "\u001f /ctx-status"}"#).is_some());
    }

    #[test]
    fn a_longer_word_is_not_the_command() {
        assert!(request(r#"{"prompt": "/ctx-statusfoo"}"#).is_none());
        assert!(request(r#"{"prompt": "/ctx-status-x --verbose"}"#).is_none());
        assert!(request(r#"{"prompt": "/ctx-status\u3000now"}"#).is_some());
    }

    #[test]
    fn verbose_flag_is_a_word_after_the_command() {
        assert!(
            request(r#"{"prompt": "/ctx-status --verbose"}"#)
                .unwrap()
                .verbose
        );
        assert!(!request(r#"{"prompt": "/ctx-status"}"#).unwrap().verbose);
        assert!(
            !request(r#"{"prompt": "/ctx-status x--verbose"}"#)
                .unwrap()
                .verbose
        );
    }

    #[test]
    fn session_key_sanitizes_ids_and_hashes_transcripts() {
        let by_id = request(r#"{"prompt": "/ctx-status", "session_id": "a b/é"}"#).unwrap();
        assert_eq!(by_id.key.as_deref(), Some("a_b__"));
        let by_path = request(r#"{"prompt": "/ctx-status", "transcript_path": "/t"}"#).unwrap();
        assert_eq!(by_path.key, Some(md5_hex(b"/t")));
        let none = request(r#"{"prompt": "/ctx-status", "session_id": ""}"#).unwrap();
        assert!(none.key.is_none());
    }
}
