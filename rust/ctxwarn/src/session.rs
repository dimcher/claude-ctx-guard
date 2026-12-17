//! Which signal file belongs to which session, and which files in the state folders are ours to prune.
use ctx_guard_common::md5::md5_hex;
use serde_json::Value;

const KEY_MAX_CHARS: usize = 64;
const STATE_NAME_LEN: usize = 32;

fn safe_char(c: char) -> char {
    if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
        c
    } else {
        '_'
    }
}

fn session_id(event: &Value) -> Option<&str> {
    event
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

/// The session id made safe for a file name, or the transcript path hash when there is none.
pub fn session_key(event: &Value, transcript: &str) -> String {
    match session_id(event) {
        Some(id) => id.chars().map(safe_char).take(KEY_MAX_CHARS).collect(),
        None => md5_hex(transcript.as_bytes()),
    }
}

fn is_state_name(name: &str) -> bool {
    name.len() == STATE_NAME_LEN && name.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn is_own_temp_name(stem: &str) -> bool {
    let Some(rest) = stem.strip_prefix('.') else {
        return false;
    };
    rest.split_once('.')
        .is_some_and(|(name, pid)| is_state_name(name) && is_digits(pid))
}

/// A scan state file, or a temp file a killed hook left behind.
pub fn is_state_file(name: &str) -> bool {
    if is_state_name(name) {
        return true;
    }
    name.strip_suffix(".tmp")
        .is_some_and(|stem| is_state_name(stem) || is_own_temp_name(stem))
}

pub fn is_session_signal(name: &str) -> bool {
    !name.starts_with('.')
        && [".json", ".json.lock", ".json.tmp"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unsafe_characters_in_a_session_id_become_underscores() {
        let event = json!({"session_id": "../a b/c"});
        assert_eq!(session_key(&event, "t"), "___a_b_c");
    }

    #[test]
    fn a_missing_session_id_falls_back_to_the_transcript_hash() {
        let key = session_key(&json!({}), "/tmp/t.jsonl");
        assert_eq!(key, md5_hex(b"/tmp/t.jsonl"));
    }

    #[test]
    fn only_hex_names_of_the_right_length_are_state_files() {
        assert!(is_state_file("0123456789abcdef0123456789abcdef"));
        assert!(!is_state_file("0123456789ABCDEF0123456789abcdef"));
        assert!(!is_state_file(".prune-stamp.json"));
    }

    #[test]
    fn temp_files_left_by_a_killed_hook_are_pruned_too() {
        let name = "0123456789abcdef0123456789abcdef";
        assert!(is_state_file(&format!(".{name}.4242.tmp")));
        assert!(is_state_file(&format!("{name}.tmp")));
        assert!(!is_state_file(&format!(".{name}..tmp")));
        assert!(!is_state_file(&format!(".{name}.42x.tmp")));
        assert!(!is_state_file(&format!("{name}.lock")));
    }
}
