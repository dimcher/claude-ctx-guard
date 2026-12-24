//! `--compact-session <id>`: the tray's per-session Compact button. Same screen checks as the idle path, but no wait.
use crate::ended::session_terminals;
use crate::log::log;
use crate::pyfmt::R;
use crate::screen::{is_timeout, run_iterm, screen_check};
use serde_json::{json, Map, Value};

const SENT: &str = "sent";

const REPLIES: [(&str, &str); 10] = [
    ("sent", "Sent /compact"),
    ("no-terminal", "This session is not open in a terminal"),
    (
        "several-terminals",
        "This session is open in more than one terminal, so nothing was typed",
    ),
    ("iterm-timeout", "iTerm2 did not answer in time"),
    ("no-iterm", "iTerm2 is not running"),
    ("no-match", "Could not find this session's iTerm2 tab"),
    (
        "screen-changed",
        "The screen changed, so nothing was typed. Try again",
    ),
    (
        "prompt-not-empty",
        "Not sent: the prompt shows text or a suggestion (turn off prompt suggestions in /config)",
    ),
    ("dialog", "Not sent: a question or dialog is open"),
    ("background-work", "Not sent: the session is still working"),
];

type Outcome = (String, Map<String, Value>);

fn outcome(result: &str) -> Outcome {
    (result.to_string(), Map::new())
}

fn reply_for(result: &str) -> &str {
    REPLIES
        .iter()
        .find(|(key, _)| *key == result)
        .map_or(result, |(_, text)| text)
}

fn compact_on_request(tty: &str) -> R<Outcome> {
    let screen = run_iterm(tty, "read", "")?;
    if screen == "no-iterm" || screen == "no-match" {
        return Ok(outcome(&screen));
    }
    let (reason, prompt_line) = screen_check(&screen);
    if let Some(reason) = reason {
        let mut details = Map::new();
        details.insert("last_prompt_line".into(), json!(prompt_line));
        return Ok((reason.to_string(), details));
    }
    Ok(outcome(run_iterm(tty, "send", &screen)?.trim()))
}

fn compact_with_timeout(tty: &str) -> R<Outcome> {
    match compact_on_request(tty) {
        Err(error) if is_timeout(&error) => Ok(outcome("iterm-timeout")),
        other => other,
    }
}

fn compact_in(tty: Option<&str>, terminals: &[String]) -> R<Outcome> {
    if terminals.is_empty() {
        return Ok(outcome("no-terminal"));
    }
    let Some(tty) = tty else {
        let mut details = Map::new();
        details.insert("terminals".into(), json!(terminals));
        return Ok(("several-terminals".to_string(), details));
    };
    compact_with_timeout(tty)
}

fn single_terminal(terminals: &[String]) -> Option<&str> {
    match terminals {
        [only] => Some(only),
        _ => None,
    }
}

fn log_panel_compact(
    result: &str,
    tty: Option<&str>,
    session_id: &str,
    details: Map<String, Value>,
) {
    let mut row = Map::new();
    row.insert("result".into(), json!("panel-compact"));
    row.insert("outcome".into(), json!(result));
    row.insert("tty".into(), json!(tty));
    row.insert("session_id".into(), json!(session_id));
    row.extend(details);
    log(Value::Object(row));
}

fn compact_session_now(session_id: &str) -> R<String> {
    let terminals = session_terminals(session_id);
    let tty = single_terminal(&terminals);
    let (result, details) = compact_in(tty, &terminals)?;
    log_panel_compact(&result, tty, session_id, details);
    Ok(result)
}

fn exit_code(result: &str) -> i32 {
    i32::from(result != SENT)
}

/// Prints the reply for the session's compact attempt and returns the exit code: 0 only when it was sent.
pub fn run_compact_session(args: &[String]) -> i32 {
    let result = match args.first() {
        Some(session_id) => compact_session_now(session_id),
        None => Ok("no-terminal".to_string()),
    };
    match result {
        Ok(result) => {
            println!("{}", reply_for(&result));
            exit_code(&result)
        }
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_results_have_the_panel_text_and_unknown_ones_pass_through() {
        assert_eq!(reply_for("sent"), "Sent /compact");
        assert_eq!(
            reply_for("dialog"),
            "Not sent: a question or dialog is open"
        );
        assert_eq!(reply_for("something-else"), "something-else");
    }

    #[test]
    fn only_a_sent_result_exits_zero() {
        assert_eq!(exit_code("sent"), 0);
        assert_eq!(exit_code("no-terminal"), 1);
    }

    #[test]
    fn one_terminal_is_chosen_and_several_are_not() {
        let one = vec!["/dev/ttys001".to_string()];
        let two = vec!["/dev/ttys001".to_string(), "/dev/ttys002".to_string()];
        assert_eq!(single_terminal(&one), Some("/dev/ttys001"));
        assert_eq!(single_terminal(&two), None);
        assert_eq!(single_terminal(&[]), None);
    }

    #[test]
    fn no_terminal_and_several_terminals_never_touch_iterm() {
        assert_eq!(compact_in(None, &[]).unwrap().0, "no-terminal");
        let two = vec!["/dev/ttys001".to_string(), "/dev/ttys002".to_string()];
        let (result, details) = compact_in(None, &two).unwrap();
        assert_eq!(result, "several-terminals");
        assert_eq!(details["terminals"], json!(two));
    }
}
