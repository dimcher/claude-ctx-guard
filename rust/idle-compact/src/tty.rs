//! Finds the terminal of the session by walking up the parent processes with `ps`.
use crate::pyfmt::{io_text, repr_str, R};
use std::process::Command;

type ProcessInfo = (Option<i64>, Option<String>);

fn parse_pid(token: &str) -> R<i64> {
    token.parse::<i64>().map_err(|_| {
        format!(
            "invalid literal for int() with base 10: {}",
            repr_str(token)
        )
    })
}

fn parse_process_info(output: &str) -> R<ProcessInfo> {
    let tokens: Vec<&str> = output.split_whitespace().collect();
    if tokens.len() < 2 {
        return Ok((None, None));
    }
    Ok((Some(parse_pid(tokens[0])?), Some(tokens[1].to_string())))
}

fn process_info(pid: i64) -> R<ProcessInfo> {
    let output = Command::new("ps")
        .args(["-o", "ppid=,tty=", "-p", &pid.to_string()])
        .output()
        .map_err(|error| io_text(&error, "ps"))?;
    parse_process_info(&String::from_utf8_lossy(&output.stdout))
}

fn is_real_tty(tty: &str) -> bool {
    !tty.is_empty() && tty != "??" && tty != "-"
}

/// Returns the session's tty and the pid that owns it: the nearest ancestor with a real tty, Claude Code itself.
pub fn find_terminal() -> R<Option<(String, i64)>> {
    let mut pid = unsafe { libc::getppid() } as i64;
    while pid > 1 {
        let (parent, tty) = process_info(pid)?;
        if let Some(tty) = tty.filter(|t| is_real_tty(t)) {
            return Ok(Some((format!("/dev/{}", tty), pid)));
        }
        pid = parent.unwrap_or(0);
    }
    Ok(None)
}

/// True when the process that owned the tty at queue time is gone or moved, so a new session or a shell may sit there.
pub fn session_left_terminal(tty: &str, owner: Option<i64>) -> R<bool> {
    let Some(owner) = owner else {
        return Ok(false);
    };
    let (_, owner_tty) = process_info(owner)?;
    Ok(owner_tty
        .filter(|t| !t.is_empty())
        .map(|t| format!("/dev/{}", t))
        .as_deref()
        != Some(tty))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_info_reads_parent_and_tty() {
        assert_eq!(
            parse_process_info("  123 ttys004\n").unwrap(),
            (Some(123), Some("ttys004".to_string()))
        );
    }

    #[test]
    fn short_output_gives_nothing() {
        assert_eq!(parse_process_info("").unwrap(), (None, None));
    }

    #[test]
    fn non_numeric_parent_is_an_error() {
        assert_eq!(
            parse_process_info("x ??").unwrap_err(),
            "invalid literal for int() with base 10: 'x'"
        );
    }

    #[test]
    fn detached_ttys_are_not_real() {
        assert!(!is_real_tty("??"));
        assert!(!is_real_tty("-"));
        assert!(is_real_tty("ttys001"));
    }
}
