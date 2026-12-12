use crate::log_event;
use serde_json::json;
use std::panic::{self, PanicHookInfo, UnwindSafe};
use std::sync::Mutex;

const ERROR_TEXT_CHARS: usize = 200;

static LAST_PANIC: Mutex<Option<String>> = Mutex::new(None);

fn remember_panic(info: &PanicHookInfo) {
    if let Ok(mut slot) = LAST_PANIC.lock() {
        *slot = Some(info.to_string());
    }
}

fn take_panic_text() -> String {
    LAST_PANIC
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
        .unwrap_or_else(|| "panic".to_string())
}

fn shorten(text: &str) -> String {
    text.chars().take(ERROR_TEXT_CHARS).collect()
}

/// Logs a crash the way health-dashboard counts errors: `result: "error"` on a `crash_error` event.
pub fn log_crash(hook: &str, text: &str) {
    log_event(
        hook,
        "crash_error",
        json!({ "result": "error", "error": shorten(text) }),
    );
}

/// Panics when CTX_GUARD_FORCE_PANIC names this hook. Only in a build with the `crash-test`
/// feature, so the tests can crash a real binary; release builds never read the variable.
#[cfg(feature = "crash-test")]
fn forced_panic(hook: &str) {
    if std::env::var("CTX_GUARD_FORCE_PANIC").as_deref() == Ok(hook) {
        panic!("forced panic for {hook}");
    }
}

#[cfg(not(feature = "crash-test"))]
fn forced_panic(_hook: &str) {}

/// Runs a hook's body and turns a panic into a logged crash instead of exit code 101.
///
/// Returns false when the body panicked. The default panic message on stderr is silenced, because
/// Claude Code would show it as a hook error; the text goes to the log instead.
pub fn guard<F: FnOnce() + UnwindSafe>(hook: &str, body: F) -> bool {
    panic::set_hook(Box::new(remember_panic));
    let finished = panic::catch_unwind(|| {
        forced_panic(hook);
        body()
    })
    .is_ok();
    if !finished {
        let text = take_panic_text();
        let _ = panic::catch_unwind(|| log_crash(hook, &text));
    }
    finished
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::with_home;

    fn read_log(home: &std::path::Path) -> String {
        std::fs::read_to_string(home.join(".claude/context-guard/log.jsonl")).unwrap_or_default()
    }

    #[test]
    fn a_panic_is_logged_as_an_error_and_reported() {
        with_home(|home| {
            assert!(!guard("demo", || panic!("boom at step 3")));
            let log = read_log(home);
            assert!(log.contains("\"event\": \"crash_error\""));
            assert!(log.contains("\"result\": \"error\""));
            assert!(log.contains("boom at step 3"));
        });
    }

    #[test]
    fn a_clean_run_logs_nothing() {
        with_home(|home| {
            assert!(guard("demo", || {}));
            assert_eq!(read_log(home), "");
        });
    }

    #[test]
    fn long_panic_text_is_cut_to_the_log_limit() {
        assert_eq!(shorten(&"x".repeat(500)).len(), ERROR_TEXT_CHARS);
    }
}
