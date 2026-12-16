use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::new(());

const CLEARED_VARS: [&str; 5] = [
    "IDLE_COMPACT_TOKENS",
    "IDLE_COMPACT_CEILING",
    "IDLE_COMPACT_CACHE_RATIO",
    "IDLE_COMPACT_WAIT",
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
];

/// The variable `crate::home` reads: `HOME`, or `USERPROFILE` on Windows.
const HOME_VAR: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

fn fresh_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ctx-guard-test-{}-{}",
        std::process::id(),
        crate::now_millis()
    ));
    let _ = fs::create_dir_all(&dir);
    dir
}

pub(crate) fn with_home<T>(body: impl FnOnce(&Path) -> T) -> T {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = fresh_dir();
    let old_home = std::env::var_os(HOME_VAR);
    std::env::set_var(HOME_VAR, &dir);
    CLEARED_VARS.iter().for_each(|v| std::env::remove_var(v));
    let out = body(&dir);
    match old_home {
        Some(h) => std::env::set_var(HOME_VAR, h),
        None => std::env::remove_var(HOME_VAR),
    }
    let _ = fs::remove_dir_all(&dir);
    out
}

pub(crate) fn write_state_file(name: &str, text: &str) {
    let dir = crate::state_dir();
    let _ = fs::create_dir_all(&dir);
    let _ = fs::write(dir.join(name), text);
}
